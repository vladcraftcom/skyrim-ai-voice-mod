//! High-Fidelity Local CUDA Zero-Shot Voice Cloning Adapter (`M41-3`, journal#570, #763).
//!
//! Calls the local `tools/xtts_server/server.py` (`XTTS-v2` CUDA microservice on `127.0.0.1:17425`)
//! with the NPC's authentic Skyrim `VoiceType` reference clip resolved from
//! `data/voice_references/manifest.json` (preferring native `ru`/`en` clip with automatic
//! cross-lingual EN->RU fallback).

use crate::bsa_extractor::VoiceReferenceManifest;
use crate::{MvpTwoVoiceRoster, detect_text_language, estimate_wav_duration_ms};
use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, NoopDebugCallback, NpcProfile, TTSPort,
    TtsResult, VoiceProfile,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DEFAULT_XTTS_SERVER_URL: &str = "http://127.0.0.1:17425";

pub struct XttsLocalCloneTtsAdapter {
    client: reqwest::Client,
    base_url: String,
    manifest: RwLock<VoiceReferenceManifest>,
    output_dir: PathBuf,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl XttsLocalCloneTtsAdapter {
    pub fn new(
        base_url: impl Into<String>,
        manifest: VoiceReferenceManifest,
        output_dir: PathBuf,
    ) -> Self {
        // No synthesis timeout (user request): wait patiently for queued GPU synthesis
        // while keeping a short connect_timeout so offline server fails fast.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            manifest: RwLock::new(manifest),
            output_dir,
            debug_cb: Arc::new(NoopDebugCallback),
        }
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = cb;
        self
    }

    pub fn reload_manifest(&self, manifest: VoiceReferenceManifest) {
        if let Ok(mut g) = self.manifest.write() {
            *g = manifest;
        }
    }

    /// Resolves `(ref_path, resolved_voice_type)` for a given `VoiceProfile` and language tag.
    pub fn resolve_reference_path(&self, profile: &VoiceProfile, lang: &str) -> Option<(String, String)> {
        if let Some(explicit) = &profile.clone_reference_path {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() && std::path::Path::new(trimmed).exists() {
                return Some((trimmed.to_string(), profile.voice_id.clone()));
            }
        }
        let is_female = MvpTwoVoiceRoster::is_female(&profile.gender);
        let guard = self.manifest.read().ok()?;
        let entry = guard.resolve(&profile.voice_id, lang, is_female)?;
        Some((entry.path.clone(), entry.voice_type.clone()))
    }
}

#[async_trait]
impl TTSPort for XttsLocalCloneTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        if let Some(vp) = &npc.voice_profile {
            if !vp.voice_id.trim().is_empty() {
                return vp.clone();
            }
        }
        let mut base = MvpTwoVoiceRoster::resolve(npc);
        // Derive default Skyrim VoiceType archetype when SKSE hasn't sent one yet.
        let race_l = npc.race.to_ascii_lowercase();
        let is_female = MvpTwoVoiceRoster::is_female(&npc.gender);
        let vt = if npc.name.to_ascii_lowercase().contains("guard") {
            "maleguard"
        } else if race_l.contains("khajiit") {
            if is_female { "femalekhajiit" } else { "malekhajiit" }
        } else if race_l.contains("argonian") {
            if is_female { "femaleargonian" } else { "maleargonian" }
        } else if race_l.contains("elf") || race_l.contains("dunmer") || race_l.contains("altmer") {
            if is_female { "femaleelfhaughty" } else { "maleelfhaughty" }
        } else if is_female {
            "femalenord"
        } else {
            "malenord"
        };
        base.voice_id = vt.to_string();
        base
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(TtsResult {
                audio_path: None,
                duration_ms: 0,
                voice_profile: profile.clone(),
            });
        }

        let lang_tag = detect_text_language(trimmed);
        let short_lang = if lang_tag.starts_with("ru") { "ru" } else { "en" };
        let (ref_path, resolved_vt) = self
            .resolve_reference_path(profile, &lang_tag)
            .ok_or_else(|| {
                DomainError::TtsError(format!(
                    "no Skyrim voice reference found for voice_id='{}' lang='{}'",
                    profile.voice_id, short_lang
                ))
            })?;

        let started = Instant::now();
        let url = format!("{}/synthesize", self.base_url);
        let resp = self
            .client
            .post(&url)
            .json(&json!({
                "text": trimmed,
                "lang": short_lang,
                "voice_type": resolved_vt,
                "speaker_wav": ref_path,
            }))
            .send()
            .await
            .map_err(|e| DomainError::TtsError(format!("XTTS server {url} unreachable: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            return Err(DomainError::TtsError(format!(
                "XTTS server HTTP {status}: {err_body}"
            )));
        }

        let wav_bytes = resp
            .bytes()
            .await
            .map_err(|e| DomainError::TtsError(format!("XTTS read body: {e}")))?;
        if wav_bytes.len() < 44 {
            return Err(DomainError::TtsError("XTTS returned empty/invalid WAV".into()));
        }

        let _ = std::fs::create_dir_all(&self.output_dir);
        let file_path = self
            .output_dir
            .join(format!("xtts_{}_{}.wav", resolved_vt, Uuid::new_v4().simple()));
        std::fs::write(&file_path, &wav_bytes)
            .map_err(|e| DomainError::TtsError(format!("write XTTS WAV: {e}")))?;

        let duration_ms = estimate_wav_duration_ms(&wav_bytes, trimmed);
        let latency_ms = started.elapsed().as_millis() as u64;

        self.debug_cb
            .emit(
                "tts:voice_cloned",
                json!({
                    "npc_id": profile.voice_id,
                    "voice_type": resolved_vt,
                    "lang": short_lang,
                    "engine": "local_xtts_cuda",
                    "ref_path": ref_path,
                    "latency_ms": latency_ms,
                    "wav_bytes": wav_bytes.len(),
                }),
            )
            .await;

        let mut out_profile = profile.clone();
        out_profile.clone_reference_path = Some(ref_path);
        Ok(TtsResult {
            audio_path: Some(file_path.to_string_lossy().to_string()),
            duration_ms,
            voice_profile: out_profile,
        })
    }
}
