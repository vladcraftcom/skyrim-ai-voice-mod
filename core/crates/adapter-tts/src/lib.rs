use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, NoopDebugCallback, NpcProfile, TTSPort,
    TtsResult, VoiceProfile,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;

pub const MVP_FEMALE_VOICE_ID: &str = "mvp_female";
pub const MVP_MALE_VOICE_ID: &str = "mvp_male";

/// Profile-ready text-first TTS adapter (resolves deterministic per-NPC voice profiles
/// with optional voice-clone reference hook; used in unit/offline tests).
#[derive(Debug, Default, Clone)]
pub struct ProfileStubTtsAdapter;

#[async_trait]
impl TTSPort for ProfileStubTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        if let Some(profile) = &npc.voice_profile {
            return profile.clone();
        }
        VoiceProfile {
            voice_id: format!(
                "archetype_{}_{}",
                npc.race.to_lowercase(),
                npc.gender.to_lowercase()
            ),
            race: npc.race.clone(),
            gender: npc.gender.clone(),
            pitch: 1.0,
            clone_reference_path: None,
        }
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let duration_ms = estimate_text_duration_ms(text);
        Ok(TtsResult {
            audio_path: None,
            duration_ms,
            voice_profile: profile.clone(),
        })
    }
}

/// MVP 2-voice roster (1 Male + 1 Female) behind `TTSPort` (journal#517).
/// Preserves `VoiceProfile` metadata (`race`, `gender`, `clone_reference_path`) so future
/// ElevenLabs or local RVC voice-cloning adapters can drop in with zero domain changes.
pub struct MvpTwoVoiceRoster;

impl MvpTwoVoiceRoster {
    pub fn is_female(gender: &str) -> bool {
        let g = gender.trim().to_ascii_lowercase();
        matches!(g.as_str(), "female" | "f" | "woman" | "жен" | "женский")
    }

    pub fn resolve(npc: &NpcProfile) -> VoiceProfile {
        let is_female = Self::is_female(&npc.gender);
        let voice_id = if is_female {
            MVP_FEMALE_VOICE_ID.to_string()
        } else {
            MVP_MALE_VOICE_ID.to_string()
        };
        let clone_reference_path = npc
            .voice_profile
            .as_ref()
            .and_then(|vp| vp.clone_reference_path.clone());
        VoiceProfile {
            voice_id,
            race: npc.race.clone(),
            gender: if is_female {
                "Female".to_string()
            } else {
                "Male".to_string()
            },
            pitch: 1.0,
            clone_reference_path,
        }
    }
}

/// Detects whether synthesized text is Russian (Cyrillic) or English (default).
pub fn detect_text_language(text: &str) -> String {
    let has_cyrillic = text
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    if has_cyrillic {
        "ru-RU".to_string()
    } else {
        "en-US".to_string()
    }
}

pub fn estimate_text_duration_ms(text: &str) -> u64 {
    (text.chars().count() as u64 * 45).clamp(600, 15_000)
}

/// Parses RIFF/WAVE `fmt ` byte-rate and `data` chunk length to estimate audio duration accurately.
pub fn estimate_wav_duration_ms(wav_bytes: &[u8], fallback_text: &str) -> u64 {
    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return estimate_text_duration_ms(fallback_text);
    }
    let mut byte_rate: Option<u32> = None;
    let mut data_size: Option<u32> = None;
    let mut offset = 12usize;
    while offset + 8 <= wav_bytes.len() {
        let chunk_id = &wav_bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            wav_bytes[offset + 4],
            wav_bytes[offset + 5],
            wav_bytes[offset + 6],
            wav_bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        if chunk_id == b"fmt " && payload_start + 12 <= wav_bytes.len() {
            let br = u32::from_le_bytes([
                wav_bytes[payload_start + 8],
                wav_bytes[payload_start + 9],
                wav_bytes[payload_start + 10],
                wav_bytes[payload_start + 11],
            ]);
            if br > 0 {
                byte_rate = Some(br);
            }
        } else if chunk_id == b"data" {
            data_size = Some(chunk_size as u32);
        }
        let padded = chunk_size + (chunk_size % 2);
        offset = payload_start.saturating_add(padded);
        if chunk_size == 0 && offset == payload_start {
            break;
        }
    }
    if let (Some(br), Some(ds)) = (byte_rate, data_size) {
        let ms = ((ds as u64) * 1000) / (br as u64);
        if ms > 0 {
            return ms.clamp(250, 60_000);
        }
    }
    estimate_text_duration_ms(fallback_text)
}

/// Synthesis job streamed to the connected Android Companion App over SSE (`tts_synthesize_request`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsSynthesisJob {
    pub request_id: String,
    pub text: String,
    pub voice_id: String,
    pub gender: String,
    pub language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AndroidTtsBridgeStatus {
    pub worker_online: bool,
    pub device_name: Option<String>,
    pub pending_requests: usize,
    pub output_dir: String,
}

/// Shared coordinator between `AndroidCompanionTtsAdapter` (outbound `TTSPort`) and the
/// Sidecar HTTP/SSE endpoints (`POST /api/tts/register_worker`, `POST /api/tts/upload/{request_id}`).
pub struct AndroidTtsBridge {
    worker_online: AtomicBool,
    device_name: RwLock<Option<String>>,
    job_tx: broadcast::Sender<TtsSynthesisJob>,
    pending: Mutex<HashMap<String, oneshot::Sender<(PathBuf, Vec<u8>)>>>,
    output_dir: PathBuf,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl AndroidTtsBridge {
    pub fn new(output_dir: PathBuf, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        let (job_tx, _) = broadcast::channel(64);
        Self {
            worker_online: AtomicBool::new(false),
            device_name: RwLock::new(None),
            job_tx,
            pending: Mutex::new(HashMap::new()),
            output_dir,
            debug_cb,
        }
    }

    pub fn from_env(debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        let output_dir = std::env::var("TTS_OUTPUT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("skyrim_ai_tts"));
        Self::new(output_dir, debug_cb)
    }

    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    pub fn register_worker(&self, online: bool, device_name: Option<String>) {
        self.worker_online.store(online, Ordering::SeqCst);
        if let Ok(mut guard) = self.device_name.write() {
            *guard = if online { device_name } else { None };
        }
    }

    pub fn is_worker_online(&self) -> bool {
        self.worker_online.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> AndroidTtsBridgeStatus {
        let device_name = self.device_name.read().ok().and_then(|g| g.clone());
        let pending_requests = self.pending.lock().map(|m| m.len()).unwrap_or(0);
        AndroidTtsBridgeStatus {
            worker_online: self.is_worker_online(),
            device_name,
            pending_requests,
            output_dir: self.output_dir.to_string_lossy().to_string(),
        }
    }

    pub fn subscribe_jobs(&self) -> broadcast::Receiver<TtsSynthesisJob> {
        self.job_tx.subscribe()
    }

    /// Dispatches a `TtsSynthesisJob` to the connected Android Companion App and awaits
    /// the uploaded WAV file up to `timeout`.
    pub async fn request_synthesis(
        &self,
        text: &str,
        profile: &VoiceProfile,
        timeout: Duration,
    ) -> Result<(PathBuf, Vec<u8>), String> {
        if !self.is_worker_online() {
            return Err("android_tts_worker_offline".to_string());
        }
        let request_id = format!("tts_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let language = detect_text_language(text);
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| "pending_lock_poisoned".to_string())?;
            guard.insert(request_id.clone(), tx);
        }

        let job = TtsSynthesisJob {
            request_id: request_id.clone(),
            text: text.to_string(),
            voice_id: profile.voice_id.clone(),
            gender: profile.gender.clone(),
            language,
        };
        let _ = self.job_tx.send(job);

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&request_id);
                }
                Err("android_tts_channel_closed".to_string())
            }
            Err(_) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.remove(&request_id);
                }
                Err("android_tts_timeout".to_string())
            }
        }
    }

    /// Called by `POST /api/tts/upload/{request_id}` when the Android Companion App uploads
    /// synthesized WAV bytes. Validates the RIFF header, persists the WAV file, emits
    /// `tts:android_upload_received`, and resolves any awaiting `AndroidCompanionTtsAdapter`.
    pub async fn submit_upload(&self, request_id: &str, wav_bytes: Vec<u8>) -> Result<PathBuf, String> {
        if wav_bytes.len() < 12 || &wav_bytes[0..4] != b"RIFF" {
            return Err("invalid_wav_payload: missing RIFF header".to_string());
        }
        tokio::fs::create_dir_all(&self.output_dir)
            .await
            .map_err(|e| format!("failed to create tts output dir: {e}"))?;
        let safe_id: String = request_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let file_name = if safe_id.is_empty() {
            format!("android_{}.wav", Uuid::new_v4().simple())
        } else {
            format!("android_{safe_id}.wav")
        };
        let out_path = self.output_dir.join(file_name);
        tokio::fs::write(&out_path, &wav_bytes)
            .await
            .map_err(|e| format!("failed to write uploaded wav: {e}"))?;

        let sender = self
            .pending
            .lock()
            .ok()
            .and_then(|mut guard| guard.remove(request_id));
        let matched_pending = sender.is_some();
        if let Some(tx) = sender {
            let _ = tx.send((out_path.clone(), wav_bytes.clone()));
        }

        self.debug_cb
            .emit(
                "tts:android_upload_received",
                json!({
                    "request_id": request_id,
                    "bytes": wav_bytes.len(),
                    "audio_path": out_path.to_string_lossy().to_string(),
                    "matched_pending": matched_pending,
                }),
            )
            .await;

        Ok(out_path)
    }
}

/// Outbound `TTSPort` adapter backed by Android's native Google Neural `TextToSpeech`
/// via the Companion App bridge (`AndroidTtsBridge`).
pub struct AndroidCompanionTtsAdapter {
    bridge: Arc<AndroidTtsBridge>,
    timeout: Duration,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl AndroidCompanionTtsAdapter {
    pub fn new(
        bridge: Arc<AndroidTtsBridge>,
        timeout: Duration,
        debug_cb: Arc<dyn DebugCallbackPort>,
    ) -> Self {
        Self {
            bridge,
            timeout,
            debug_cb,
        }
    }

    pub fn is_worker_online(&self) -> bool {
        self.bridge.is_worker_online()
    }
}

#[async_trait]
impl TTSPort for AndroidCompanionTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        MvpTwoVoiceRoster::resolve(npc)
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let trimmed = text.trim();
        if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_alphanumeric()) {
            return Ok(TtsResult {
                audio_path: None,
                duration_ms: 0,
                voice_profile: profile.clone(),
            });
        }

        let (path, wav_bytes) = self
            .bridge
            .request_synthesis(trimmed, profile, self.timeout)
            .await
            .map_err(DomainError::TtsError)?;

        let duration_ms = estimate_wav_duration_ms(&wav_bytes, trimmed);
        let path_str = path.to_string_lossy().to_string();
        let language = detect_text_language(trimmed);

        self.debug_cb
            .emit(
                "tts:synthesized",
                json!({
                    "backend": "android_google_tts",
                    "voice_id": profile.voice_id,
                    "gender": profile.gender,
                    "language": language,
                    "audio_path": path_str,
                    "bytes": wav_bytes.len(),
                    "duration_ms": duration_ms,
                }),
            )
            .await;

        Ok(TtsResult {
            audio_path: Some(path_str),
            duration_ms,
            voice_profile: profile.clone(),
        })
    }
}

/// Local PC `TTSPort` adapter: invokes optional `PIPER_EXE` + male/female `.onnx` models if
/// configured, or falls back to Windows SAPI5 (`System.Speech`) writing real RIFF/PCM `.wav`
/// files into `%TEMP%/skyrim_ai_tts/`.
pub struct LocalProcessTtsAdapter {
    output_dir: PathBuf,
    piper_exe: Option<PathBuf>,
    piper_male_model: Option<PathBuf>,
    piper_female_model: Option<PathBuf>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl LocalProcessTtsAdapter {
    pub fn new(output_dir: PathBuf, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        Self {
            output_dir,
            piper_exe: None,
            piper_male_model: None,
            piper_female_model: None,
            debug_cb,
        }
    }

    pub fn from_env(debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        let output_dir = std::env::var("TTS_OUTPUT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("skyrim_ai_tts"));
        let env_path = |key: &str| {
            std::env::var(key)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
        };
        Self {
            output_dir,
            piper_exe: env_path("PIPER_EXE"),
            piper_male_model: env_path("PIPER_MALE_MODEL"),
            piper_female_model: env_path("PIPER_FEMALE_MODEL"),
            debug_cb,
        }
    }

    async fn synthesize_via_piper(
        &self,
        piper_exe: &Path,
        model_path: &Path,
        text: &str,
        out_path: &Path,
    ) -> Result<(), String> {
        let mut child = tokio::process::Command::new(piper_exe)
            .arg("--model")
            .arg(model_path)
            .arg("--output_file")
            .arg(out_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn piper: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .await
                .map_err(|e| format!("failed to write piper stdin: {e}"))?;
            let _ = stdin.write_all(b"\n").await;
        }

        let output = tokio::time::timeout(Duration::from_secs(12), child.wait_with_output())
            .await
            .map_err(|_| "piper_synthesis_timeout".to_string())?
            .map_err(|e| format!("piper wait failed: {e}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("piper exited with {}: {stderr}", output.status));
        }
        Ok(())
    }

    async fn synthesize_via_windows_sapi5(
        &self,
        text: &str,
        is_female: bool,
        out_path: &Path,
    ) -> Result<(), String> {
        let gender_hint = if is_female { "Female" } else { "Male" };
        // Pass text & output path via environment variables to avoid all shell-escaping hazards.
        let ps_script = r#"
Add-Type -AssemblyName System.Speech
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    if ($env:SKYRIM_TTS_GENDER -eq 'Female') {
        $synth.SelectVoiceByHints([System.Speech.Synthesis.VoiceGender]::Female)
    } else {
        $synth.SelectVoiceByHints([System.Speech.Synthesis.VoiceGender]::Male)
    }
} catch {}
$synth.SetOutputToWaveFile($env:SKYRIM_TTS_OUT)
$synth.Speak($env:SKYRIM_TTS_TEXT)
$synth.Dispose()
"#;
        let output = tokio::time::timeout(
            Duration::from_secs(15),
            tokio::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
                .env("SKYRIM_TTS_TEXT", text)
                .env("SKYRIM_TTS_GENDER", gender_hint)
                .env("SKYRIM_TTS_OUT", out_path.as_os_str())
                .output(),
        )
        .await
        .map_err(|_| "windows_sapi5_timeout".to_string())?
        .map_err(|e| format!("failed to invoke powershell SAPI5: {e}"))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("SAPI5 failed ({}): {stderr}", output.status));
        }
        Ok(())
    }
}

#[async_trait]
impl TTSPort for LocalProcessTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        MvpTwoVoiceRoster::resolve(npc)
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let trimmed = text.trim();
        if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_alphanumeric()) {
            return Ok(TtsResult {
                audio_path: None,
                duration_ms: 0,
                voice_profile: profile.clone(),
            });
        }

        tokio::fs::create_dir_all(&self.output_dir)
            .await
            .map_err(|e| DomainError::TtsError(format!("failed to create tts output dir: {e}")))?;

        let is_female = MvpTwoVoiceRoster::is_female(&profile.gender)
            || profile.voice_id == MVP_FEMALE_VOICE_ID;
        let out_path = self
            .output_dir
            .join(format!("local_{}.wav", Uuid::new_v4().simple()));

        let mut backend = "windows_sapi5";
        let piper_model = if is_female {
            self.piper_female_model.as_deref()
        } else {
            self.piper_male_model.as_deref()
        };

        let mut synthesized = false;
        if let (Some(exe), Some(model)) = (self.piper_exe.as_deref(), piper_model) {
            if exe.exists() && model.exists() {
                match self.synthesize_via_piper(exe, model, trimmed, &out_path).await {
                    Ok(()) => {
                        backend = "piper";
                        synthesized = true;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Piper synthesis failed; falling back to Windows SAPI5");
                    }
                }
            }
        }

        if !synthesized {
            if let Err(e) = self
                .synthesize_via_windows_sapi5(trimmed, is_female, &out_path)
                .await
            {
                tracing::warn!(error = %e, "Windows SAPI5 synthesis failed; returning text-only TtsResult");
                return Ok(TtsResult {
                    audio_path: None,
                    duration_ms: estimate_text_duration_ms(trimmed),
                    voice_profile: profile.clone(),
                });
            }
        }

        let wav_bytes = tokio::fs::read(&out_path)
            .await
            .map_err(|e| DomainError::TtsError(format!("failed to read synthesized wav: {e}")))?;
        if wav_bytes.len() < 12 || &wav_bytes[0..4] != b"RIFF" {
            return Err(DomainError::TtsError(
                "synthesized file is not a valid RIFF/WAVE file".to_string(),
            ));
        }

        let duration_ms = estimate_wav_duration_ms(&wav_bytes, trimmed);
        let path_str = out_path.to_string_lossy().to_string();
        let language = detect_text_language(trimmed);

        self.debug_cb
            .emit(
                "tts:synthesized",
                json!({
                    "backend": backend,
                    "voice_id": profile.voice_id,
                    "gender": profile.gender,
                    "language": language,
                    "audio_path": path_str,
                    "bytes": wav_bytes.len(),
                    "duration_ms": duration_ms,
                }),
            )
            .await;

        Ok(TtsResult {
            audio_path: Some(path_str),
            duration_ms,
            voice_profile: profile.clone(),
        })
    }
}

/// Composite hexagonal `TTSPort`: prefers `AndroidCompanionTtsAdapter` (Google Neural RU+EN
/// voices) whenever the Android Companion worker is online, transparently falling back to
/// `LocalProcessTtsAdapter` (Piper CLI / Windows SAPI5) when offline or on timeout.
pub struct CompositeTtsAdapter {
    android: Arc<AndroidCompanionTtsAdapter>,
    local: Arc<LocalProcessTtsAdapter>,
}

impl CompositeTtsAdapter {
    pub fn new(
        android: Arc<AndroidCompanionTtsAdapter>,
        local: Arc<LocalProcessTtsAdapter>,
    ) -> Self {
        Self { android, local }
    }

    pub fn from_bridge(
        bridge: Arc<AndroidTtsBridge>,
        debug_cb: Arc<dyn DebugCallbackPort>,
    ) -> Self {
        let timeout_ms = std::env::var("ANDROID_TTS_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(4_000);
        let android = Arc::new(AndroidCompanionTtsAdapter::new(
            bridge,
            Duration::from_millis(timeout_ms),
            debug_cb.clone(),
        ));
        let local = Arc::new(LocalProcessTtsAdapter::from_env(debug_cb));
        Self::new(android, local)
    }

    pub fn noop_for_tests() -> Self {
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(NoopDebugCallback);
        let bridge = Arc::new(AndroidTtsBridge::from_env(cb.clone()));
        Self::from_bridge(bridge, cb)
    }
}

#[async_trait]
impl TTSPort for CompositeTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        MvpTwoVoiceRoster::resolve(npc)
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        if self.android.is_worker_online() {
            match self.android.synthesize(text, profile).await {
                Ok(res) => return Ok(res),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "AndroidCompanionTtsAdapter failed/timed out; falling back to LocalProcessTtsAdapter"
                    );
                }
            }
        }
        self.local.synthesize(text, profile).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_npc(name: &str, gender: &str, clone_ref: Option<&str>) -> NpcProfile {
        NpcProfile {
            id: name.to_lowercase(),
            name: name.into(),
            race: "Nord".into(),
            gender: gender.into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec![],
            base_lore: "Resident".into(),
            player_relationship: 0.0,
            capabilities: vec![],
            voice_profile: clone_ref.map(|p| VoiceProfile {
                voice_id: "custom_rvc".into(),
                race: "Nord".into(),
                gender: gender.into(),
                pitch: 1.0,
                clone_reference_path: Some(p.into()),
            }),
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 50,
        }
    }

    /// Minimal valid 16-bit mono 22050 Hz RIFF/WAVE buffer for mocked integration tests.
    fn make_minimal_wav_bytes(data_len: usize) -> Vec<u8> {
        let mut buf = Vec::with_capacity(44 + data_len);
        let chunk_size = (36 + data_len) as u32;
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&chunk_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&22050u32.to_le_bytes()); // sample rate
        buf.extend_from_slice(&44100u32.to_le_bytes()); // byte rate
        buf.extend_from_slice(&2u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&(data_len as u32).to_le_bytes());
        buf.resize(44 + data_len, 0u8);
        buf
    }

    #[tokio::test]
    async fn resolves_explicit_profile_or_deterministic_archetype() {
        let tts = ProfileStubTtsAdapter;
        let generic = sample_npc("Alvor", "Male", None);
        let profile = tts.resolve_voice_profile(&generic);
        assert_eq!(profile.voice_id, "archetype_nord_male");

        let res = tts.synthesize("Need something forged?", &profile).await.unwrap();
        assert!(res.duration_ms >= 600);
        assert_eq!(res.audio_path, None);
    }

    #[test]
    fn mvp_two_voice_roster_maps_male_and_female_and_preserves_clone_hook() {
        let male = sample_npc("Balgruuf", "Male", Some("voices/balgruuf.wav"));
        let female = sample_npc("Lydia", "Female", None);
        let unknown = sample_npc("Guard", "Unknown", None);

        let pm = MvpTwoVoiceRoster::resolve(&male);
        assert_eq!(pm.voice_id, MVP_MALE_VOICE_ID);
        assert_eq!(pm.gender, "Male");
        assert_eq!(pm.clone_reference_path.as_deref(), Some("voices/balgruuf.wav"));

        let pf = MvpTwoVoiceRoster::resolve(&female);
        assert_eq!(pf.voice_id, MVP_FEMALE_VOICE_ID);
        assert_eq!(pf.gender, "Female");

        let pu = MvpTwoVoiceRoster::resolve(&unknown);
        assert_eq!(pu.voice_id, MVP_MALE_VOICE_ID);
    }

    #[tokio::test]
    async fn local_process_tts_synthesizes_real_riff_wav_on_windows() {
        let out_dir = std::env::temp_dir().join(format!("skyrim_ai_tts_test_{}", Uuid::new_v4().simple()));
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(NoopDebugCallback);
        let adapter = LocalProcessTtsAdapter::new(out_dir.clone(), cb);
        let female = sample_npc("Lydia", "Female", None);
        let profile = adapter.resolve_voice_profile(&female);

        let res = adapter
            .synthesize("I am sworn to carry your burdens.", &profile)
            .await
            .unwrap();
        let path_str = res.audio_path.expect("expected real WAV path from Windows SAPI5");
        let bytes = tokio::fs::read(&path_str).await.unwrap();
        assert!(bytes.len() > 44, "WAV must be non-empty");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert!(res.duration_ms >= 250);

        let _ = tokio::fs::remove_dir_all(&out_dir).await;
    }

    #[tokio::test]
    async fn composite_tts_prefers_android_upload_and_falls_back_to_local_on_timeout() {
        let out_dir = std::env::temp_dir().join(format!("skyrim_ai_tts_bridge_{}", Uuid::new_v4().simple()));
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(NoopDebugCallback);
        let bridge = Arc::new(AndroidTtsBridge::new(out_dir.clone(), cb.clone()));
        bridge.register_worker(true, Some("Samsung S26 Ultra".into()));

        let android = Arc::new(AndroidCompanionTtsAdapter::new(
            bridge.clone(),
            Duration::from_millis(800),
            cb.clone(),
        ));
        let local = Arc::new(LocalProcessTtsAdapter::new(out_dir.clone(), cb));
        let composite = CompositeTtsAdapter::new(android, local);

        let npc = sample_npc("Ysolda", "Female", None);
        let profile = composite.resolve_voice_profile(&npc);

        // 1) Happy path: mock Android worker receives SSE job and uploads WAV bytes.
        let mut rx = bridge.subscribe_jobs();
        let bridge_clone = bridge.clone();
        let responder = tokio::spawn(async move {
            let job = rx.recv().await.expect("expected TtsSynthesisJob");
            assert_eq!(job.language, "ru-RU");
            assert_eq!(job.voice_id, MVP_FEMALE_VOICE_ID);
            let wav = make_minimal_wav_bytes(44100); // 1.0s of 22050Hz 16-bit mono
            bridge_clone
                .submit_upload(&job.request_id, wav)
                .await
                .expect("upload should succeed");
        });

        let res = composite
            .synthesize("Добро пожаловать в Вайтран!", &profile)
            .await
            .unwrap();
        responder.await.unwrap();
        let path_str = res.audio_path.expect("expected android WAV path");
        assert!(path_str.contains("android_tts_"));
        assert_eq!(res.duration_ms, 1000);

        // 2) Timeout path: no Android responder -> transparently falls back to LocalProcessTtsAdapter.
        let fallback_res = composite
            .synthesize("Watch the skies, traveler.", &profile)
            .await
            .unwrap();
        let fb_path = fallback_res
            .audio_path
            .expect("expected local fallback WAV path");
        assert!(fb_path.contains("local_"));
        let bytes = tokio::fs::read(&fb_path).await.unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");

        let _ = tokio::fs::remove_dir_all(&out_dir).await;
    }
}
