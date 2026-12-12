use async_trait::async_trait;
use domain::{ASRPort, AsrResult, DomainResult};

/// Text-first stub adapter for ASRPort (swapped for whisper-rs in Milestone 2).
#[derive(Debug, Default, Clone)]
pub struct TextStubAsrAdapter;

#[async_trait]
impl ASRPort for TextStubAsrAdapter {
    async fn transcribe(&self, audio_pcm: &[u8], sample_rate: u32) -> DomainResult<AsrResult> {
        let text = String::from_utf8_lossy(audio_pcm).trim().to_string();
        let duration_ms = if sample_rate > 0 {
            ((audio_pcm.len() as u64) * 1000) / (sample_rate as u64 * 2).max(1)
        } else {
            0
        };
        Ok(AsrResult {
            text,
            language: Some("en".into()),
            duration_ms,
        })
    }
}
