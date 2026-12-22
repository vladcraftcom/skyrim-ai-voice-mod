//! High-Fidelity Local CUDA/CPU `k2-fsa/OmniVoice` Zero-Shot Voice Cloning Adapter (M55-3, journal#959, #963).
//!
//! Calls `tools/omnivoice_server/server.py` (`http://127.0.0.1:8789/synthesize`) which uses
//! pre-encoded `.pt` `VoiceClonePrompt` checkpoints from `data/omnivoice_profiles/manifest.json`
//! (124 RU + 122 EN original Skyrim BSA voices) to synthesize 24 kHz mono WAVs at ~1.94 GB VRAM
//! and RTF ~0.21 on RTX 4060. Falls back cleanly to a secondary `TTSPort` if unreachable.

use crate::{MvpTwoVoiceRoster, detect_text_language, estimate_wav_duration_ms};
use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, NoopDebugCallback, NpcProfile, TTSPort,
    TtsResult, VoiceProfile,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DEFAULT_OMNIVOICE_SERVER_URL: &str = "http://127.0.0.1:8789";

pub struct OmniVoiceTtsAdapter {
    client: reqwest::Client,
    base_url: String,
    speech_speed: f32,
    output_dir: PathBuf,
    fallback: Option<Arc<dyn TTSPort>>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl OmniVoiceTtsAdapter {
    pub fn new(base_url: impl Into<String>, output_dir: PathBuf) -> Self {
        // Bounded per-request timeout (45s) so a stalled GPU/HTTP call can never deadlock
        // an ActionGraph lookahead pipeline forever; falls back cleanly to CPU TTS if needed.
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let speech_speed = std::env::var("VOICE_SPEECH_SPEED")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(1.28)
            .clamp(0.75, 1.5);
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            speech_speed,
            output_dir,
            fallback: None,
            debug_cb: Arc::new(NoopDebugCallback),
        }
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speech_speed = speed.clamp(0.75, 1.5);
        self
    }

    pub fn with_fallback(mut self, fallback: Arc<dyn TTSPort>) -> Self {
        self.fallback = Some(fallback);
        self
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = cb;
        self
    }
}

#[async_trait]
impl TTSPort for OmniVoiceTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        if let Some(vp) = &npc.voice_profile {
            let vid = vp.voice_id.trim();
            if !vid.is_empty() && !vid.starts_with("mvp_") {
                return vp.clone();
            }
        }
        let mut base = MvpTwoVoiceRoster::resolve(npc);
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
        let voice_type = if profile.voice_id.trim().is_empty() {
            if MvpTwoVoiceRoster::is_female(&profile.gender) {
                "femalenord".to_string()
            } else {
                "malenord".to_string()
            }
        } else {
            profile.voice_id.trim().to_ascii_lowercase()
        };

        let started = Instant::now();
        let url = format!("{}/synthesize", self.base_url);
        let send_res = self
            .client
            .post(&url)
            .json(&json!({
                "text": trimmed,
                "lang": short_lang,
                "voice_type": voice_type,
                "speed": self.speech_speed,
                "format": "wav",
            }))
            .send()
            .await;

        let err_reason = match send_res {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(wav_bytes) if wav_bytes.len() >= 44 => {
                    let _ = std::fs::create_dir_all(&self.output_dir);
                    let file_path = self.output_dir.join(format!(
                        "omnivoice_{}_{}.wav",
                        voice_type,
                        Uuid::new_v4().simple()
                    ));
                    std::fs::write(&file_path, &wav_bytes).map_err(|e| {
                        DomainError::TtsError(format!("write omnivoice wav: {e}"))
                    })?;
                    let duration_ms = estimate_wav_duration_ms(&wav_bytes, trimmed);
                    let elapsed_ms = started.elapsed().as_millis() as u64;
                    self.debug_cb
                        .emit(
                            "tts:omnivoice_synthesized",
                            json!({
                                "voice_type": voice_type,
                                "lang": short_lang,
                                "bytes": wav_bytes.len(),
                                "duration_ms": duration_ms,
                                "elapsed_ms": elapsed_ms,
                            }),
                        )
                        .await;
                    return Ok(TtsResult {
                        audio_path: Some(file_path.to_string_lossy().to_string()),
                        duration_ms,
                        voice_profile: profile.clone(),
                    });
                }
                Ok(_) => "OmniVoice returned empty/invalid WAV".to_string(),
                Err(e) => format!("OmniVoice read body failed: {e}"),
            },
            Ok(resp) => format!("OmniVoice HTTP {}", resp.status()),
            Err(e) => format!("OmniVoice server {url} unreachable: {e}"),
        };

        self.debug_cb
            .emit(
                "tts:omnivoice_error",
                json!({
                    "voice_type": voice_type,
                    "lang": short_lang,
                    "reason": err_reason,
                }),
            )
            .await;

        if let Some(fb) = &self.fallback {
            tracing::warn!(reason = %err_reason, "OmniVoice synthesis failed; falling back");
            return fb.synthesize(trimmed, profile).await;
        }
        Err(DomainError::TtsError(err_reason))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct DummyFallbackTts;

    #[async_trait]
    impl TTSPort for DummyFallbackTts {
        fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
            MvpTwoVoiceRoster::resolve(npc)
        }

        async fn synthesize(&self, _text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
            Ok(TtsResult {
                audio_path: Some("fallback_piper.wav".into()),
                duration_ms: 900,
                voice_profile: profile.clone(),
            })
        }
    }

    fn minimal_wav_24k() -> Vec<u8> {
        let mut wav = vec![0u8; 44 + 4800];
        wav[0..4].copy_from_slice(b"RIFF");
        let chunk_sz = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&chunk_sz.to_le_bytes());
        wav[8..12].copy_from_slice(b"WAVE");
        wav[12..16].copy_from_slice(b"fmt ");
        wav[16..20].copy_from_slice(&16u32.to_le_bytes());
        wav[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        wav[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
        wav[24..28].copy_from_slice(&24000u32.to_le_bytes());
        wav[28..32].copy_from_slice(&48000u32.to_le_bytes());
        wav[32..34].copy_from_slice(&2u16.to_le_bytes());
        wav[34..36].copy_from_slice(&16u16.to_le_bytes());
        wav[36..40].copy_from_slice(b"data");
        wav[40..44].copy_from_slice(&4800u32.to_le_bytes());
        wav
    }

    #[tokio::test]
    async fn m55_3_omnivoice_tts_adapter_synthesizes_and_falls_back() {
        // 1. Happy path against mocked HTTP OmniVoice server
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let wav_fixture = minimal_wav_24k();
        let wav_len = wav_fixture.len();

        let srv = tokio::spawn(async move {
            // Request 1: 200 OK with 24kHz WAV
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req_str.contains("POST /synthesize"));
            assert!(req_str.contains("\"voice_type\":\"maleuniquebalgruuf\""));
            assert!(req_str.contains("\"lang\":\"ru\""));
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {wav_len}\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(&wav_fixture).await.unwrap();

            // Request 2: 503 Service Unavailable -> triggers fallback
            let (mut sock2, _) = listener.accept().await.unwrap();
            let mut buf2 = vec![0u8; 4096];
            let _ = sock2.read(&mut buf2).await.unwrap();
            sock2
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 7\r\nConnection: close\r\n\r\noffline")
                .await
                .unwrap();
        });

        let out_dir = std::env::temp_dir().join(format!("m55_3_omni_{}", Uuid::new_v4().simple()));
        let adapter = OmniVoiceTtsAdapter::new(format!("http://{addr}"), out_dir.clone())
            .with_speed(1.2)
            .with_fallback(Arc::new(DummyFallbackTts));
        let profile = VoiceProfile {
            voice_id: "MaleUniqueBalgruuf".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            pitch: 1.0,
            clone_reference_path: None,
        };

        let ok_res = adapter
            .synthesize("Добро пожаловать в Драконий Предел.", &profile)
            .await
            .expect("OmniVoice happy path must succeed");
        let path = ok_res.audio_path.expect("must write WAV file");
        assert!(std::path::Path::new(&path).exists());
        assert!(ok_res.duration_ms > 0);

        let fb_res = adapter
            .synthesize("Вторая реплика при недоступном сервере.", &profile)
            .await
            .expect("503 must cleanly fall back to DummyFallbackTts");
        assert_eq!(fb_res.audio_path.as_deref(), Some("fallback_piper.wav"));

        srv.await.unwrap();
        let _ = std::fs::remove_dir_all(&out_dir);
    }
}
