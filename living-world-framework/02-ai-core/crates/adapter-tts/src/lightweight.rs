//! Lightweight Zero-VRAM CPU Voice Adapter (`M41-3`, journal#570, #763).
//!
//! Designed for PCs with integrated graphics or low-VRAM GPUs: wraps local CPU TTS
//! (`LocalProcessTtsAdapter`, e.g. Piper or Windows SAPI5) and applies fast pure-Rust
//! per-`VoiceType` pitch & cadence DSP shaping so Skyrim archetypes (Guards, Nords,
//! Khajiit, Argonians, Elders, Female Commanders) sound distinct at 0 VRAM and $0 cost.

use crate::{LocalProcessTtsAdapter, MvpTwoVoiceRoster, detect_text_language, estimate_wav_duration_ms};
use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, NoopDebugCallback, NpcProfile, TTSPort,
    TtsResult, VoiceProfile,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Deterministic DSP pitch/speed profile for a Skyrim `VoiceType`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuVoiceDspProfile {
    /// Resampling pitch factor (< 1.0 deeper/lower voice, > 1.0 higher voice).
    pub pitch_factor: f32,
}

impl CpuVoiceDspProfile {
    pub fn for_voice_type(voice_type: &str, is_female: bool) -> Self {
        let vt = voice_type.trim().to_ascii_lowercase();
        let pitch_factor = if vt.contains("brute") || vt.contains("orc") || vt.contains("commander") && !is_female {
            0.84
        } else if vt.contains("guard") || vt.contains("soldier") || vt.contains("nord") && !is_female {
            0.90
        } else if vt.contains("old") || vt.contains("elder") || vt.contains("greybeard") {
            0.86
        } else if vt.contains("khajiit") || vt.contains("argonian") {
            if is_female { 0.94 } else { 0.88 }
        } else if vt.contains("youngeager") || vt.contains("child") {
            if is_female { 1.12 } else { 1.08 }
        } else if vt.contains("elf") || vt.contains("sultry") {
            if is_female { 1.05 } else { 1.02 }
        } else if is_female {
            1.04
        } else {
            0.95
        };
        Self { pitch_factor }
    }
}

/// Applies fast linear-interpolated pitch/speed shaping to a standard 16-bit PCM RIFF/WAVE buffer.
/// Returns a valid RIFF/WAVE byte vector with updated chunk sizes.
pub fn shape_pcm16_wav_pitch(wav: &[u8], pitch_factor: f32) -> DomainResult<Vec<u8>> {
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(DomainError::TtsError("invalid WAV header for CPU voice shaping".into()));
    }
    let factor = pitch_factor.clamp(0.70, 1.35);
    if (factor - 1.0).abs() < 0.005 {
        return Ok(wav.to_vec());
    }

    // Locate `fmt ` and `data` chunks.
    let mut channels: u16 = 1;
    let mut sample_rate: u32 = 22_050;
    let mut bits_per_sample: u16 = 16;
    let mut data_slice: Option<&[u8]> = None;

    let mut off = 12usize;
    while off + 8 <= wav.len() {
        let id = &wav[off..off + 4];
        let sz = u32::from_le_bytes([wav[off + 4], wav[off + 5], wav[off + 6], wav[off + 7]]) as usize;
        let body_start = off + 8;
        let body_end = (body_start + sz).min(wav.len());
        if id == b"fmt " && body_end - body_start >= 16 {
            channels = u16::from_le_bytes([wav[body_start + 2], wav[body_start + 3]]);
            sample_rate = u32::from_le_bytes([
                wav[body_start + 4],
                wav[body_start + 5],
                wav[body_start + 6],
                wav[body_start + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([wav[body_start + 14], wav[body_start + 15]]);
        } else if id == b"data" {
            data_slice = Some(&wav[body_start..body_end]);
        }
        off = body_start + sz + (sz % 2);
    }

    let Some(pcm_bytes) = data_slice else {
        return Ok(wav.to_vec());
    };
    if bits_per_sample != 16 || channels == 0 || pcm_bytes.len() < 4 {
        return Ok(wav.to_vec());
    }

    let ch = channels as usize;
    let frame_count = pcm_bytes.len() / (2 * ch);
    if frame_count < 2 {
        return Ok(wav.to_vec());
    }
    let out_frames = ((frame_count as f32) / factor).round().max(1.0) as usize;
    let mut out_pcm = Vec::with_capacity(out_frames * 2 * ch);

    for i in 0..out_frames {
        let src_pos = (i as f32) * factor;
        let idx0 = (src_pos.floor() as usize).min(frame_count - 1);
        let idx1 = (idx0 + 1).min(frame_count - 1);
        let frac = src_pos - (idx0 as f32);

        for c in 0..ch {
            let b0 = (idx0 * ch + c) * 2;
            let b1 = (idx1 * ch + c) * 2;
            let s0 = i16::from_le_bytes([pcm_bytes[b0], pcm_bytes[b0 + 1]]) as f32;
            let s1 = i16::from_le_bytes([pcm_bytes[b1], pcm_bytes[b1 + 1]]) as f32;
            let interp = (s0 + (s1 - s0) * frac).clamp(-32768.0, 32767.0) as i16;
            out_pcm.extend_from_slice(&interp.to_le_bytes());
        }
    }

    let byte_rate = sample_rate * (channels as u32) * 2;
    let block_align = channels * 2;
    let data_len = out_pcm.len() as u32;
    let riff_len = 36u32.saturating_add(data_len);

    let mut out = Vec::with_capacity(44 + out_pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&out_pcm);
    Ok(out)
}

pub struct LightweightCpuVoiceTtsAdapter {
    base: LocalProcessTtsAdapter,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl LightweightCpuVoiceTtsAdapter {
    pub fn new(output_dir: PathBuf) -> Self {
        Self {
            base: LocalProcessTtsAdapter::new(output_dir, Arc::new(NoopDebugCallback)),
            debug_cb: Arc::new(NoopDebugCallback),
        }
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = cb;
        self
    }
}

#[async_trait]
impl TTSPort for LightweightCpuVoiceTtsAdapter {
    fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
        if let Some(vp) = &npc.voice_profile {
            if !vp.voice_id.trim().is_empty() {
                return vp.clone();
            }
        }
        let mut base = MvpTwoVoiceRoster::resolve(npc);
        let is_female = MvpTwoVoiceRoster::is_female(&npc.gender);
        base.pitch = CpuVoiceDspProfile::for_voice_type(&npc.name, is_female).pitch_factor;
        base
    }

    async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
        let started = Instant::now();
        let mut res = self.base.synthesize(text, profile).await?;
        let is_female = MvpTwoVoiceRoster::is_female(&profile.gender);
        let dsp = CpuVoiceDspProfile::for_voice_type(&profile.voice_id, is_female);
        let mut final_bytes = 0usize;

        if let Some(path_str) = &res.audio_path {
            if let Ok(raw) = std::fs::read(path_str) {
                if let Ok(shaped) = shape_pcm16_wav_pitch(&raw, dsp.pitch_factor) {
                    final_bytes = shaped.len();
                    let _ = std::fs::write(path_str, &shaped);
                    res.duration_ms = estimate_wav_duration_ms(&shaped, text);
                }
            }
        }

        let lang_tag = detect_text_language(text);
        let short_lang = if lang_tag.starts_with("ru") { "ru" } else { "en" };
        self.debug_cb
            .emit(
                "tts:voice_cloned",
                json!({
                    "npc_id": profile.voice_id,
                    "voice_type": profile.voice_id,
                    "lang": short_lang,
                    "engine": "local_lightweight_cpu",
                    "ref_path": null,
                    "pitch_factor": dsp.pitch_factor,
                    "latency_ms": started.elapsed().as_millis() as u64,
                    "wav_bytes": final_bytes,
                }),
            )
            .await;

        Ok(res)
    }
}
