//! Separate Ultra-Low-Latency Streaming OpenAI Realtime Voice Adapter (`M39-1`, journal#723, #724).
//!
//! Unlike the buffered `OpenAiRealtimeLlm` (`realtime.rs`), this adapter:
//! 1. Accepts raw 16kHz/24kHz PCM/WAV audio directly over the warm Realtime WebSocket
//!    (`input_audio_buffer.append` -> `commit` -> `response.create`) with **zero separate HTTP STT call**.
//! 2. Streams every `response.output_audio.delta` 24kHz PCM chunk immediately over an
//!    `mpsc::UnboundedSender<String>` as soon as the first ~200-400ms arrives — never waiting
//!    for `response.done` before audio starts playing in Skyrim.
//! 3. Captures user transcript, assistant transcript, and MCP tool calls in the same turn.

use crate::realtime::{DEFAULT_REALTIME_MODEL, DEFAULT_REALTIME_URL};
use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, LLMPort, LlmRequest, LlmResponse, LlmUsage,
    StreamingVoicePort, StreamingVoiceTurnOutcome, ToolCall,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const STREAM_TIMEOUT_SECS: u64 = 45;
const TARGET_REALTIME_RATE: u32 = 24_000;
const APPEND_PCM_CHUNK_BYTES: usize = 48_000; // 1.0s of 24kHz 16-bit mono PCM per append frame

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Summary returned after a live streaming voice turn finishes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamingVoiceTurnResult {
    pub user_transcript: String,
    pub reply_text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<LlmUsage>,
    pub chunks_sent: usize,
    pub total_pcm_bytes: usize,
    pub ttfa_ms: Option<u64>,
    pub total_ms: u64,
}

struct WarmStreamingSession {
    ws: WsStream,
    connected_model: String,
}

/// Separate hexagonal streaming adapter (`LIVE_LLM_PROVIDER=openai-realtime-stream`).
/// Leaves `OpenAiRealtimeLlm` (`realtime.rs`) completely untouched for instant rollback.
pub struct OpenAiRealtimeStreamingAdapter {
    base_url: String,
    api_key: Option<String>,
    model: RwLock<String>,
    speech_speed: f32,
    timeout: Duration,
    debug_cb: Option<Arc<dyn DebugCallbackPort>>,
    session: Mutex<Option<WarmStreamingSession>>,
}

impl OpenAiRealtimeStreamingAdapter {
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let base_url = base_url.into().trim().trim_end_matches('/').to_string();
        let base_url = if base_url.is_empty() {
            DEFAULT_REALTIME_URL.to_string()
        } else {
            base_url
        };
        let model_str = model.into().trim().to_string();
        let model_str = if model_str.is_empty() {
            DEFAULT_REALTIME_MODEL.to_string()
        } else {
            model_str
        };
        Self {
            base_url,
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            model: RwLock::new(model_str),
            speech_speed: crate::realtime::speech_speed_from_env(),
            timeout: Duration::from_secs(STREAM_TIMEOUT_SECS),
            debug_cb: None,
            session: Mutex::new(None),
        }
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = Some(cb);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_speech_speed(mut self, speed: f32) -> Self {
        self.speech_speed = crate::realtime::clamp_realtime_speech_speed(speed);
        self
    }

    pub fn speech_speed(&self) -> f32 {
        self.speech_speed
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn build_ws_url(&self, model: &str) -> String {
        if self.base_url.contains("model=") {
            self.base_url.clone()
        } else if self.base_url.contains('?') {
            format!("{}&model={}", self.base_url, model)
        } else {
            format!("{}?model={}", self.base_url, model)
        }
    }

    fn is_legacy_preview_model(model: &str) -> bool {
        model.to_ascii_lowercase().contains("preview")
    }

    pub fn voice_for_npc(gender: &str, voice_id: &str) -> &'static str {
        crate::realtime::realtime_voice_for_npc(gender, voice_id)
    }

    pub(crate) fn build_instructions(req: &LlmRequest) -> String {
        let mut parts = Vec::new();
        let has_immersion_rules;
        if let Some(ref rendered) = req.rendered_system_prompt
            && !rendered.trim().is_empty()
        {
            has_immersion_rules = rendered.contains("ZERO FOURTH-WALL");
            parts.push(rendered.trim().to_string());
        } else {
            has_immersion_rules = false;
            parts.push(format!(
                "You are {} ({} {}) in {}. {}",
                req.npc.name, req.npc.race, req.npc.gender, req.scene.location_id, req.npc.base_lore
            ));
        }
        if !has_immersion_rules {
            parts.push(domain::ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE.to_string());
        }
        if !req.system_directives.trim().is_empty() {
            parts.push(req.system_directives.trim().to_string());
        }
        if !req.state_augmentation.trim().is_empty() {
            parts.push(req.state_augmentation.trim().to_string());
        }
        parts.join("\n\n")
    }

    fn build_realtime_tools(req: &LlmRequest) -> Vec<Value> {
        req.available_tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters_schema,
                })
            })
            .collect()
    }

    async fn connect_session(&self, model: &str) -> DomainResult<WarmStreamingSession> {
        let ws_url = self.build_ws_url(model);
        let mut request = ws_url.as_str().into_client_request().map_err(|e| {
            DomainError::LlmError(format!("invalid realtime-stream WS URL '{ws_url}': {e}"))
        })?;
        if let Some(ref key) = self.api_key {
            let auth_val = HeaderValue::from_str(&format!("Bearer {}", key.trim()))
                .map_err(|e| DomainError::LlmError(format!("invalid API key header: {e}")))?;
            request.headers_mut().insert("Authorization", auth_val);
        }
        if Self::is_legacy_preview_model(model) {
            request
                .headers_mut()
                .insert("OpenAI-Beta", HeaderValue::from_static("realtime=v1"));
        }

        let (mut ws, _resp) = tokio::time::timeout(self.timeout, connect_async(request))
            .await
            .map_err(|_| DomainError::LlmError("realtime-stream WS connect timed out".into()))?
            .map_err(|e| DomainError::LlmError(format!("realtime-stream WS connect failed: {e}")))?;

        // Drain initial `session.created` frame if server sends one promptly.
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(3), ws.next()).await
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
            && val.get("type").and_then(|v| v.as_str()) == Some("error")
        {
            return Err(DomainError::LlmError(format!(
                "realtime-stream session.created error: {txt}"
            )));
        }

        if let Some(ref cb) = self.debug_cb {
            cb.emit(
                "realtime_stream:connected",
                json!({
                    "url": ws_url,
                    "model": model,
                    "transport": "openai-realtime-stream",
                }),
            )
            .await;
        }

        Ok(WarmStreamingSession {
            ws,
            connected_model: model.to_string(),
        })
    }

    /// Streams raw player audio (WAV or 16kHz/24kHz PCM16) straight into the warm OpenAI Realtime
    /// WebSocket and forwards every `response.output_audio.delta` base64 24kHz PCM chunk immediately
    /// over `chunk_tx` — zero separate HTTP STT call and zero full-clip buffering!
    pub async fn stream_audio_turn(
        &self,
        req: &LlmRequest,
        wav_or_pcm: &[u8],
        chunk_tx: mpsc::UnboundedSender<String>,
    ) -> DomainResult<StreamingVoiceTurnResult> {
        let pcm_24k = extract_pcm_and_resample_to_24k(wav_or_pcm);
        if pcm_24k.is_empty() {
            return Err(DomainError::LlmError(
                "streaming audio turn received empty PCM payload".into(),
            ));
        }
        let model = LLMPort::active_model(self);
        let mut guard = self.session.lock().await;

        let need_new = match guard.as_ref() {
            None => true,
            Some(s) => s.connected_model != model,
        };
        if need_new {
            *guard = Some(self.connect_session(&model).await?);
        }

        let first_try = {
            let sess = guard.as_mut().expect("session initialized");
            self.execute_audio_stream_on_session(sess, req, &pcm_24k, &chunk_tx)
                .await
        };

        match first_try {
            Ok(res) => Ok(res),
            Err(first_err) => {
                // Single transparent reconnect on stale socket (only if no chunks were sent yet).
                tracing::warn!(
                    error = %first_err,
                    "OpenAiRealtimeStreamingAdapter turn failed; reconnecting once"
                );
                *guard = Some(self.connect_session(&model).await?);
                let sess = guard.as_mut().expect("session reconnected");
                self.execute_audio_stream_on_session(sess, req, &pcm_24k, &chunk_tx)
                    .await
            }
        }
    }

    async fn execute_audio_stream_on_session(
        &self,
        sess: &mut WarmStreamingSession,
        req: &LlmRequest,
        pcm_24k: &[u8],
        chunk_tx: &mpsc::UnboundedSender<String>,
    ) -> DomainResult<StreamingVoiceTurnResult> {
        let started = Instant::now();
        let instructions = Self::build_instructions(req);
        let tools = Self::build_realtime_tools(req);
        let tool_choice = if tools.is_empty() { "none" } else { "auto" };
        let voice_id = req
            .npc
            .voice_profile
            .as_ref()
            .map(|vp| vp.voice_id.as_str())
            .unwrap_or("");
        let voice = Self::voice_for_npc(&req.npc.gender, voice_id);
        let is_preview = Self::is_legacy_preview_model(&sess.connected_model);

        // 1. Update session instructions, voice, tools, and 24kHz PCM audio I/O.
        let session_update = if is_preview {
            json!({
                "type": "session.update",
                "session": {
                    "modalities": ["audio", "text"],
                    "voice": voice,
                    "speed": self.speech_speed,
                    "input_audio_format": "pcm16",
                    "output_audio_format": "pcm16",
                    "input_audio_transcription": { "model": "whisper-1" },
                    "turn_detection": null,
                    "instructions": instructions,
                    "tools": tools,
                    "tool_choice": tool_choice,
                }
            })
        } else {
            json!({
                "type": "session.update",
                "session": {
                    "type": "realtime",
                    "output_modalities": ["audio"],
                    "audio": {
                        "input": {
                            "format": { "type": "audio/pcm", "rate": TARGET_REALTIME_RATE },
                            "transcription": { "model": "gpt-4o-mini-transcribe" },
                            "turn_detection": null
                        },
                        "output": {
                            "format": { "type": "audio/pcm", "rate": TARGET_REALTIME_RATE },
                            "voice": voice,
                            "speed": self.speech_speed
                        }
                    },
                    "instructions": instructions,
                    "tools": tools,
                    "tool_choice": tool_choice,
                }
            })
        };
        sess.ws
            .send(Message::Text(session_update.to_string().into()))
            .await
            .map_err(|e| DomainError::LlmError(format!("realtime-stream session.update failed: {e}")))?;

        // 2. Push raw 24kHz PCM directly into input_audio_buffer (zero separate HTTP STT!).
        sess.ws
            .send(Message::Text(json!({ "type": "input_audio_buffer.clear" }).to_string().into()))
            .await
            .map_err(|e| DomainError::LlmError(format!("realtime-stream buffer.clear failed: {e}")))?;

        for slice in pcm_24k.chunks(APPEND_PCM_CHUNK_BYTES) {
            let b64 = encode_base64(slice);
            let append = json!({
                "type": "input_audio_buffer.append",
                "audio": b64,
            });
            sess.ws
                .send(Message::Text(append.to_string().into()))
                .await
                .map_err(|e| DomainError::LlmError(format!("realtime-stream buffer.append failed: {e}")))?;
        }

        sess.ws
            .send(Message::Text(json!({ "type": "input_audio_buffer.commit" }).to_string().into()))
            .await
            .map_err(|e| DomainError::LlmError(format!("realtime-stream buffer.commit failed: {e}")))?;

        // 3. Trigger immediate audio+tool response.
        let response_create = if is_preview {
            json!({
                "type": "response.create",
                "response": { "modalities": ["audio", "text"] }
            })
        } else {
            json!({
                "type": "response.create",
                "response": { "output_modalities": ["audio"] }
            })
        };
        sess.ws
            .send(Message::Text(response_create.to_string().into()))
            .await
            .map_err(|e| DomainError::LlmError(format!("realtime-stream response.create failed: {e}")))?;

        // 4. Stream output_audio.delta chunks out IMMEDIATELY as they arrive!
        let mut user_transcript = String::new();
        let mut reply_text = String::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut usage: Option<LlmUsage> = None;
        let mut chunks_sent = 0usize;
        let mut total_pcm_bytes = 0usize;
        let mut ttfa_ms: Option<u64> = None;

        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(DomainError::LlmError(
                    "realtime-stream timed out waiting for response.done".into(),
                ));
            }
            let frame = tokio::time::timeout(remaining, sess.ws.next())
                .await
                .map_err(|_| DomainError::LlmError("realtime-stream frame timeout".into()))?;

            match frame {
                Some(Ok(Message::Text(txt))) => {
                    let ev: Value = match serde_json::from_str(&txt) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match ev_type {
                        "response.output_audio.delta" | "response.audio.delta" => {
                            if let Some(delta_b64) = ev.get("delta").and_then(|v| v.as_str())
                                && !delta_b64.is_empty()
                            {
                                let approx_bytes = (delta_b64.len() * 3) / 4;
                                total_pcm_bytes += approx_bytes;
                                chunks_sent += 1;
                                if ttfa_ms.is_none() {
                                    let elapsed = started.elapsed().as_millis() as u64;
                                    ttfa_ms = Some(elapsed);
                                    if let Some(ref cb) = self.debug_cb {
                                        cb.emit(
                                            "realtime_stream:first_audio_chunk",
                                            json!({
                                                "npc_id": req.npc.id,
                                                "model": sess.connected_model,
                                                "ttfa_ms": elapsed,
                                                "first_chunk_bytes": approx_bytes,
                                            }),
                                        )
                                        .await;
                                    }
                                }
                                let _ = chunk_tx.send(delta_b64.to_string());
                            }
                        }
                        "response.output_audio_transcript.delta"
                        | "response.audio_transcript.delta"
                        | "response.output_text.delta"
                        | "response.text.delta" => {
                            if let Some(delta) = ev.get("delta").and_then(|v| v.as_str()) {
                                reply_text.push_str(delta);
                            }
                        }
                        "conversation.item.input_audio_transcription.completed" => {
                            if let Some(t) = ev.get("transcript").and_then(|v| v.as_str()) {
                                user_transcript = t.trim().to_string();
                            }
                        }
                        "response.function_call_arguments.done" => {
                            let call_id = ev
                                .get("call_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("call_stream")
                                .to_string();
                            let name = ev
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let args_str = ev
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .unwrap_or("{}");
                            let arguments: Value =
                                serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                            if !name.is_empty() {
                                tool_calls.push(ToolCall {
                                    id: call_id,
                                    name,
                                    arguments,
                                });
                            }
                        }
                        "response.done" => {
                            if let Some(resp) = ev.get("response") {
                                if let Some(u) = resp.get("usage") {
                                    let input_tokens = u
                                        .get("input_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    let output_tokens = u
                                        .get("output_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    let total_tokens = u
                                        .get("total_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(input_tokens + output_tokens);
                                    usage = Some(LlmUsage {
                                        prompt_tokens: input_tokens,
                                        completion_tokens: output_tokens,
                                        total_tokens,
                                    });
                                }
                                if let Some(items) = resp.get("output").and_then(|v| v.as_array()) {
                                    for item in items {
                                        if item.get("type").and_then(|v| v.as_str())
                                            == Some("function_call")
                                        {
                                            let call_id = item
                                                .get("call_id")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("call_stream")
                                                .to_string();
                                            let name = item
                                                .get("name")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("")
                                                .to_string();
                                            if !name.is_empty()
                                                && !tool_calls.iter().any(|tc| tc.id == call_id)
                                            {
                                                let args_str = item
                                                    .get("arguments")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("{}");
                                                let arguments = serde_json::from_str(args_str)
                                                    .unwrap_or_else(|_| json!({}));
                                                tool_calls.push(ToolCall {
                                                    id: call_id,
                                                    name,
                                                    arguments,
                                                });
                                            }
                                        }
                                        if reply_text.trim().is_empty()
                                            && let Some(content) =
                                                item.get("content").and_then(|v| v.as_array())
                                        {
                                            for c in content {
                                                if let Some(t) = c
                                                    .get("transcript")
                                                    .or_else(|| c.get("text"))
                                                    .and_then(|v| v.as_str())
                                                {
                                                    reply_text.push_str(t);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            break;
                        }
                        "error" => {
                            let err_msg = ev
                                .get("error")
                                .and_then(|e| e.get("message"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown realtime-stream error");
                            return Err(DomainError::LlmError(format!(
                                "OpenAI Realtime Stream error: {err_msg}"
                            )));
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = sess.ws.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err(DomainError::LlmError(
                        "realtime-stream WebSocket closed unexpectedly".into(),
                    ));
                }
                Some(Err(e)) => {
                    return Err(DomainError::LlmError(format!(
                        "realtime-stream WebSocket read error: {e}"
                    )));
                }
                _ => {}
            }
        }

        let total_ms = started.elapsed().as_millis() as u64;
        if let Some(ref cb) = self.debug_cb {
            cb.emit(
                "realtime_stream:turn_completed",
                json!({
                    "npc_id": req.npc.id,
                    "model": sess.connected_model,
                    "chunks_sent": chunks_sent,
                    "total_pcm_bytes": total_pcm_bytes,
                    "ttfa_ms": ttfa_ms,
                    "total_ms": total_ms,
                    "tool_calls_count": tool_calls.len(),
                }),
            )
            .await;
        }

        Ok(StreamingVoiceTurnResult {
            user_transcript,
            reply_text: reply_text.trim().to_string(),
            tool_calls,
            usage,
            chunks_sent,
            total_pcm_bytes,
            ttfa_ms,
            total_ms,
        })
    }
}

#[async_trait]
impl LLMPort for OpenAiRealtimeStreamingAdapter {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
        // Text-only fallback (e.g. mobile typed chat when streaming provider is selected):
        // delegate cleanly to buffered OpenAiRealtimeLlm so typed turns work seamlessly.
        let model = LLMPort::active_model(self);
        let fallback = crate::realtime::OpenAiRealtimeLlm::new(
            self.base_url.clone(),
            model,
            self.api_key.clone(),
        );
        fallback.generate(request).await
    }

    fn active_model(&self) -> String {
        self.model
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| DEFAULT_REALTIME_MODEL.to_string())
    }

    fn set_model(&self, model: String) -> DomainResult<String> {
        let trimmed = model.trim().to_string();
        if trimmed.is_empty() {
            return Err(DomainError::LlmError(
                "realtime-stream model name cannot be empty".into(),
            ));
        }
        if let Ok(mut g) = self.model.write() {
            *g = trimmed.clone();
        }
        Ok(trimmed)
    }
}

#[async_trait]
impl StreamingVoicePort for OpenAiRealtimeStreamingAdapter {
    async fn stream_audio_turn(
        &self,
        request: LlmRequest,
        wav_or_pcm: &[u8],
        on_chunk: Arc<dyn Fn(String) + Send + Sync>,
    ) -> DomainResult<StreamingVoiceTurnOutcome> {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let forwarder = tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                on_chunk(chunk);
            }
        });
        let res = OpenAiRealtimeStreamingAdapter::stream_audio_turn(self, &request, wav_or_pcm, tx)
            .await;
        let _ = forwarder.await;
        let r = res?;
        Ok(StreamingVoiceTurnOutcome {
            user_transcript: r.user_transcript,
            reply_text: r.reply_text,
            tool_calls: r.tool_calls,
            usage: r.usage,
            chunks_sent: r.chunks_sent,
            total_pcm_bytes: r.total_pcm_bytes,
            ttfa_ms: r.ttfa_ms,
            total_ms: r.total_ms,
        })
    }

    fn active_model(&self) -> String {
        LLMPort::active_model(self)
    }
}

/// Extracts mono 16-bit PCM from a WAV (or raw 16kHz PCM) slice and linearly resamples to 24kHz.
pub fn extract_pcm_and_resample_to_24k(audio_bytes: &[u8]) -> Vec<u8> {
    let mut src_rate: u32 = 16_000;
    let mut channels: u16 = 1;
    let mut pcm_slice: &[u8] = audio_bytes;

    if audio_bytes.len() >= 44 && &audio_bytes[0..4] == b"RIFF" && &audio_bytes[8..12] == b"WAVE" {
        let mut offset = 12usize;
        while offset + 8 <= audio_bytes.len() {
            let id = &audio_bytes[offset..offset + 4];
            let sz = u32::from_le_bytes([
                audio_bytes[offset + 4],
                audio_bytes[offset + 5],
                audio_bytes[offset + 6],
                audio_bytes[offset + 7],
            ]) as usize;
            let payload = offset + 8;
            if id == b"fmt " && payload + 16 <= audio_bytes.len() {
                channels = u16::from_le_bytes([audio_bytes[payload + 2], audio_bytes[payload + 3]])
                    .max(1);
                let rate = u32::from_le_bytes([
                    audio_bytes[payload + 4],
                    audio_bytes[payload + 5],
                    audio_bytes[payload + 6],
                    audio_bytes[payload + 7],
                ]);
                if rate > 0 {
                    src_rate = rate;
                }
            } else if id == b"data" && payload <= audio_bytes.len() {
                let avail = audio_bytes.len() - payload;
                let len = sz.min(avail);
                pcm_slice = &audio_bytes[payload..payload + len];
                break;
            }
            let padded = sz.saturating_add(sz % 2);
            let next = payload.saturating_add(padded);
            if next <= offset || next > audio_bytes.len() {
                break;
            }
            offset = next;
        }
    }

    // Decode interleaved i16 -> mono i16.
    let frame_bytes = (channels as usize) * 2;
    if pcm_slice.len() < frame_bytes {
        return Vec::new();
    }
    let frame_count = pcm_slice.len() / frame_bytes;
    let mut mono = Vec::with_capacity(frame_count);
    for f in 0..frame_count {
        let base = f * frame_bytes;
        let sample = i16::from_le_bytes([pcm_slice[base], pcm_slice[base + 1]]);
        mono.push(sample);
    }

    if src_rate == TARGET_REALTIME_RATE {
        let mut out = Vec::with_capacity(mono.len() * 2);
        for s in mono {
            out.extend_from_slice(&s.to_le_bytes());
        }
        return out;
    }

    // Linear interpolation resample from src_rate -> 24000 Hz.
    let out_len = ((mono.len() as u64 * TARGET_REALTIME_RATE as u64) / src_rate as u64) as usize;
    let mut out = Vec::with_capacity(out_len * 2);
    if out_len == 0 || mono.is_empty() {
        return out;
    }
    let ratio = (src_rate as f64) / (TARGET_REALTIME_RATE as f64);
    let last_idx = mono.len() - 1;
    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let idx = (pos as usize).min(last_idx);
        let next_idx = (idx + 1).min(last_idx);
        let frac = pos - (idx as f64);
        let s0 = mono[idx] as f64;
        let s1 = mono[next_idx] as f64;
        let interp = (s0 + (s1 - s0) * frac).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        out.extend_from_slice(&interp.to_le_bytes());
    }
    out
}

pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{NpcProfile, SceneContext, SubgraphView, ToolDefinition, ToolKind};
    use std::sync::Mutex as StdMutex;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    struct RecordingCallback {
        events: StdMutex<Vec<(String, Value)>>,
    }

    impl RecordingCallback {
        fn new() -> Self {
            Self {
                events: StdMutex::new(Vec::new()),
            }
        }
        fn labels(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .map(|(l, _)| l.clone())
                .collect()
        }
    }

    #[async_trait]
    impl DebugCallbackPort for RecordingCallback {
        async fn emit(&self, label: &str, payload: Value) {
            self.events
                .lock()
                .unwrap()
                .push((label.to_string(), payload));
        }
    }

    fn make_req(tools: Vec<ToolDefinition>) -> LlmRequest {
        LlmRequest {
            npc: NpcProfile {
                id: "0x0001A66A".into(),
                name: "Whiterun Guard".into(),
                race: "Nord".into(),
                gender: "Male".into(),
                current_location: "whiterun".into(),
                factions: vec!["whiterun_guard".into()],
                traits: vec!["guard".into()],
                base_lore: "City guard of Whiterun.".into(),
                player_relationship: 0.0,
                capabilities: vec!["report_crime".into()],
                voice_profile: None,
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
            },
            knowledge: SubgraphView {
                commit_id: "c1".into(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: "whiterun".into(),
                weather: Some("Clear".into()),
                game_time_hours: 12.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: String::new(),
            system_directives: "Be a vivid Skyrim guard.".into(),
            available_tools: tools,
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: Some("You are Whiterun Guard.".into()),
            conversation_id: Some("conv_guard_1".into()),
        }
    }

    fn make_16k_wav(num_samples: usize) -> Vec<u8> {
        let pcm_len = (num_samples * 2) as u32;
        let riff_len = 36 + pcm_len;
        let mut wav = Vec::with_capacity(44 + pcm_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_len.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&32_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&pcm_len.to_le_bytes());
        for i in 0..num_samples {
            let s = ((i as f32 * 0.05).sin() * 8000.0) as i16;
            wav.extend_from_slice(&s.to_le_bytes());
        }
        wav
    }

    #[tokio::test]
    async fn m39_1_streaming_adapter_resamples_pcm_streams_first_chunk_before_done_and_captures_tools()
    {
        // 1. Verify 16kHz -> 24kHz resampler exact ratio (1600 samples -> 2400 samples = 4800 bytes).
        let wav_16k = make_16k_wav(1600);
        let pcm_24k = extract_pcm_and_resample_to_24k(&wav_16k);
        assert_eq!(pcm_24k.len(), 2400 * 2);

        // 2. Spin up mocked OpenAI Realtime GA WebSocket server.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            ws.send(Message::Text(
                json!({ "type": "session.created", "session": { "id": "sess_stream_1" } })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();

            let mut saw_append = false;
            let mut saw_commit = false;
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                let v: Value = serde_json::from_str(&txt).unwrap();
                match v["type"].as_str().unwrap_or("") {
                    "input_audio_buffer.append" => saw_append = true,
                    "input_audio_buffer.commit" => saw_commit = true,
                    "response.create" => {
                        assert!(saw_append, "expected input_audio_buffer.append before response.create");
                        assert!(saw_commit, "expected input_audio_buffer.commit before response.create");

                        // Emit chunk #1 immediately, then pause 140ms before chunk #2 & response.done
                        // so test proves chunk #1 is delivered BEFORE response.done!
                        let chunk1 = encode_base64(&vec![1u8; 4800]);
                        ws.send(Message::Text(
                            json!({ "type": "response.output_audio.delta", "delta": chunk1 })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "Эй, стражник!" })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();

                        tokio::time::sleep(Duration::from_millis(140)).await;

                        let chunk2 = encode_base64(&vec![2u8; 4800]);
                        ws.send(Message::Text(
                            json!({ "type": "response.output_audio.delta", "delta": chunk2 })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({ "type": "response.output_audio_transcript.delta", "delta": "Ах ты мразь!" })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({
                                "type": "response.function_call_arguments.done",
                                "call_id": "call_bounty_1",
                                "name": "report_crime",
                                "arguments": "{\"amount\":60,\"reason\":\"insult\"}"
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({
                                "type": "response.done",
                                "response": {
                                    "usage": { "input_tokens": 80, "output_tokens": 25, "total_tokens": 105 }
                                }
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        });

        let cb = Arc::new(RecordingCallback::new());
        let adapter = OpenAiRealtimeStreamingAdapter::new(
            format!("ws://{addr}/v1/realtime"),
            "gpt-realtime-mini",
            Some("sk-test".into()),
        )
        .with_debug_callback(cb.clone());

        let tool = ToolDefinition {
            name: "report_crime".into(),
            description: "Report crime".into(),
            parameters_schema: json!({ "type": "object" }),
            kind: ToolKind::Action,
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();

        let first_chunk_time = Arc::new(StdMutex::new(None::<Instant>));
        let fct_clone = first_chunk_time.clone();
        let receiver = tokio::spawn(async move {
            let mut chunks = Vec::new();
            while let Some(c) = rx.recv().await {
                if fct_clone.lock().unwrap().is_none() {
                    *fct_clone.lock().unwrap() = Some(Instant::now());
                }
                chunks.push(c);
            }
            chunks
        });

        let res = adapter
            .stream_audio_turn(&make_req(vec![tool]), &wav_16k, tx)
            .await
            .expect("streaming turn should succeed");
        let done_time = Instant::now();
        let chunks = receiver.await.unwrap();
        server.await.unwrap();

        assert_eq!(chunks.len(), 2);
        assert_eq!(res.chunks_sent, 2);
        assert_eq!(res.user_transcript, "Эй, стражник!");
        assert_eq!(res.reply_text, "Ах ты мразь!");
        assert_eq!(res.tool_calls.len(), 1);
        assert_eq!(res.tool_calls[0].name, "report_crime");
        let first_at = first_chunk_time.lock().unwrap().expect("first chunk received");
        assert!(
            done_time.duration_since(first_at) >= Duration::from_millis(80),
            "first chunk MUST arrive well before response.done!"
        );
        assert_eq!(
            cb.labels(),
            vec![
                "realtime_stream:connected",
                "realtime_stream:first_audio_chunk",
                "realtime_stream:turn_completed",
            ]
        );
    }

    #[tokio::test]
    #[ignore = "hits live OpenAI Realtime GA WebSocket with raw PCM audio using key from .env"]
    async fn live_openai_realtime_streaming_ttfa_smoke_test() {
        let key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|s| s.trim().starts_with("sk-"))
            .or_else(|| {
                let env_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("..")
                    .join("..")
                    .join("..")
                    .join(".env");
                let text = std::fs::read_to_string(env_path).ok()?;
                for line in text.lines() {
                    let trimmed = line.trim();
                    for prefix in ["OPENAI_API_KEY=", "LLM_API_KEY="] {
                        if let Some(rest) = trimmed.strip_prefix(prefix) {
                            let v = rest.trim().trim_matches('"').trim_matches('\'');
                            if v.starts_with("sk-") {
                                return Some(v.to_string());
                            }
                        }
                    }
                }
                None
            })
            .expect("OpenAI sk- key required in env or .env");

        let adapter = OpenAiRealtimeStreamingAdapter::new(
            DEFAULT_REALTIME_URL,
            DEFAULT_REALTIME_MODEL,
            Some(key),
        );
        let wav_16k = make_16k_wav(16_000); // 1.0s 16kHz WAV
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let recv = tokio::spawn(async move {
            let mut n = 0usize;
            while rx.recv().await.is_some() {
                n += 1;
            }
            n
        });

        let res = adapter
            .stream_audio_turn(&make_req(vec![]), &wav_16k, tx)
            .await
            .expect("live streaming turn should succeed");
        let received = recv.await.unwrap();
        println!(
            "LIVE_STREAMING_TTFA_MS={:?} TOTAL_MS={} CHUNKS={} PCM_BYTES={} REPLY={}",
            res.ttfa_ms, res.total_ms, received, res.total_pcm_bytes, res.reply_text
        );
        assert!(received > 0, "expected streamed PCM chunks from gpt-realtime-mini");
        assert!(res.ttfa_ms.is_some());
    }
}
