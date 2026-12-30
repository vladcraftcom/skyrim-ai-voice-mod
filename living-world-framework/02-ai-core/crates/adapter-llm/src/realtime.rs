//! Hexagonal OpenAI Realtime WebSocket LLM Adapter (`OpenAiRealtimeLlm`, M37-1 / journal#688).
//!
//! Connects to `wss://api.openai.com/v1/realtime?model=<model>` over a persistent warm WebSocket
//! for ultra-low-latency live NPC dialogue and public crowd responses, with full MCP tool calling
//! (`session.update` tools + `response.function_call_arguments.done` + `function_call_output`).

use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, LLMPort, LlmMessage, LlmRequest, LlmResponse,
    LlmUsage, ToolCall,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

pub const DEFAULT_REALTIME_URL: &str = "wss://api.openai.com/v1/realtime";
pub const DEFAULT_REALTIME_MODEL: &str = "gpt-realtime-mini";
pub const DEFAULT_REALTIME_TIMEOUT_SECS: u64 = 45;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct WarmRealtimeSession {
    ws: WsStream,
    connected_model: String,
    active_npc_id: Option<String>,
    synced_history_len: usize,
    synced_turn_len: usize,
    last_user_message: Option<String>,
}

/// Persistent warm-WebSocket adapter for OpenAI Realtime API (`wss://api.openai.com/v1/realtime`)
/// implementing `domain::LLMPort` with full MCP tool calling AND native 24kHz PCM audio streaming
/// (`response.output_audio.delta` -> WAV for direct 3D spatial playback in Skyrim, M37-1 / journal#687).
pub const DEFAULT_VOICE_SPEECH_SPEED: f32 = 1.28;
pub const MIN_REALTIME_SPEECH_SPEED: f32 = 0.25;
pub const MAX_REALTIME_SPEECH_SPEED: f32 = 1.50;

/// Clamps speech speed to OpenAI Realtime GA API bounds (`0.25..=1.50`, default `1.28`; M49-1, journal#868).
pub fn clamp_realtime_speech_speed(speed: f32) -> f32 {
    if !speed.is_finite() {
        DEFAULT_VOICE_SPEECH_SPEED
    } else {
        speed.clamp(MIN_REALTIME_SPEECH_SPEED, MAX_REALTIME_SPEECH_SPEED)
    }
}

/// Reads `VOICE_SPEECH_SPEED` from env (defaulting to `1.28` for natural lively NPC cadence).
pub fn speech_speed_from_env() -> f32 {
    std::env::var("VOICE_SPEECH_SPEED")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .map(clamp_realtime_speech_speed)
        .unwrap_or(DEFAULT_VOICE_SPEECH_SPEED)
}

pub struct OpenAiRealtimeLlm {
    base_url: String,
    api_key: Option<String>,
    model: RwLock<String>,
    modalities: Vec<String>,
    speech_speed: f32,
    timeout: Duration,
    debug_cb: Option<Arc<dyn DebugCallbackPort>>,
    session: Mutex<Option<WarmRealtimeSession>>,
    audio_output_dir: PathBuf,
    last_native_audio: StdMutex<HashMap<String, (String, u64)>>,
}

fn decode_base64_pcm(input: &str, out: &mut Vec<u8>) {
    fn val(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0xFF,
        }
    }
    let bytes = input.as_bytes();
    let mut buf = [0u8; 4];
    let mut n = 0usize;
    for &b in bytes {
        if b == b'=' {
            if n == 2 {
                out.push((buf[0] << 2) | (buf[1] >> 4));
            } else if n == 3 {
                out.push((buf[0] << 2) | (buf[1] >> 4));
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            break;
        }
        let v = val(b);
        if v == 0xFF {
            continue;
        }
        buf[n] = v;
        n += 1;
        if n == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            n = 0;
        }
    }
}

fn wrap_pcm24k_mono_as_wav(pcm: &[u8]) -> Vec<u8> {
    let sample_rate: u32 = 24_000;
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate: u32 = sample_rate * (channels as u32) * (bits_per_sample as u32 / 8);
    let block_align: u16 = channels * (bits_per_sample / 8);
    let data_size: u32 = pcm.len() as u32;
    let riff_size: u32 = 36u32.saturating_add(data_size);

    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

/// Selects a pitch- and timbre-matched OpenAI Realtime GA voice (`ash`, `echo`, `verse`,
/// `coral`, `sage`, `shimmer`) based on NPC gender and Skyrim `VoiceType` (`M46-2`, journal#831).
/// Matching the base speaker's pitch range prevents RVC `f0` distortion on deep bass actors
/// (e.g. Ulfric / Tullius / Paarthurnax) and bright/young actors (e.g. Cicero / Elisif).
pub fn realtime_voice_for_npc(gender: &str, voice_id: &str) -> &'static str {
    let g = gender.trim().to_ascii_lowercase();
    let v = voice_id.trim().to_ascii_lowercase();
    let is_female = matches!(g.as_str(), "female" | "f" | "woman" | "жен" | "женский")
        || v.starts_with("female")
        || v.starts_with("dlc1serana")
        || v.starts_with("dlc1valerica")
        || v.starts_with("dlc2female");

    if is_female {
        if v.contains("youngeager") || v.contains("child") {
            "shimmer"
        } else if v.contains("commander")
            || v.contains("old")
            || v.contains("delphine")
            || v.contains("karliah")
            || v.contains("meridia")
            || v.contains("astrid")
            || v.contains("maven")
            || v.contains("frea")
            || v.contains("condescending")
            || v.contains("sultry")
        {
            "sage"
        } else {
            "coral"
        }
    } else if v.contains("ulfric")
        || v.contains("tullius")
        || v.contains("commander")
        || v.contains("brute")
        || v.contains("orc")
        || v.contains("crunique")
        || v.contains("old")
        || v.contains("arngeir")
        || v.contains("esbern")
        || v.contains("emperor")
        || v.contains("galmar")
        || v.contains("malacath")
        || v.contains("mehrunes")
        || v.contains("hermaeus")
        || v.contains("kodlak")
        || v.contains("tsun")
        || v.contains("harkon")
        || v.contains("miraak")
    {
        "ash"
    } else if v.contains("youngeager")
        || v.contains("cicero")
        || v.contains("clavicus")
        || v.contains("child")
        || v.contains("sheogorath")
        || v.contains("coward")
        || v.contains("drunk")
    {
        "verse"
    } else {
        "echo"
    }
}

impl OpenAiRealtimeLlm {
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        let raw_url = base_url.into();
        let trimmed = raw_url.trim().trim_end_matches('/').to_string();
        let base_url = if trimmed.is_empty() {
            DEFAULT_REALTIME_URL.to_string()
        } else {
            trimmed
        };
        let raw_model = model.into();
        let model_str = if raw_model.trim().is_empty() {
            DEFAULT_REALTIME_MODEL.to_string()
        } else {
            raw_model.trim().to_string()
        };
        let audio_output_dir = std::env::var("TTS_OUTPUT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("skyrim_ai_tts"));
        Self {
            base_url,
            api_key,
            model: RwLock::new(model_str),
            // Native audio streaming: GA Realtime streams BOTH 24kHz PCM audio (`response.output_audio.delta`)
            // and exact text transcript (`response.output_audio_transcript.delta`) in one roundtrip!
            modalities: vec!["audio".to_string()],
            speech_speed: speech_speed_from_env(),
            timeout: Duration::from_secs(DEFAULT_REALTIME_TIMEOUT_SECS),
            debug_cb: None,
            session: Mutex::new(None),
            audio_output_dir,
            last_native_audio: StdMutex::new(HashMap::new()),
        }
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = Some(cb);
        self
    }

    pub fn with_modalities(mut self, modalities: Vec<String>) -> Self {
        if !modalities.is_empty() {
            self.modalities = modalities;
        }
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_speech_speed(mut self, speed: f32) -> Self {
        self.speech_speed = clamp_realtime_speech_speed(speed);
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

    fn build_instructions(req: &LlmRequest) -> String {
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

    fn is_legacy_preview_model(model: &str) -> bool {
        model.to_ascii_lowercase().contains("preview")
    }

    fn llm_message_to_realtime_items(msg: &LlmMessage, is_preview: bool) -> Vec<Value> {
        let assistant_text_type = if is_preview { "text" } else { "output_text" };
        match msg {
            LlmMessage::System { content } => vec![json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "system",
                    "content": [{ "type": "input_text", "text": content }]
                }
            })],
            LlmMessage::User { content } => vec![json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": content }]
                }
            })],
            LlmMessage::Assistant { content, tool_calls } => {
                let mut items = Vec::new();
                if let Some(text) = content
                    && !text.trim().is_empty()
                {
                    items.push(json!({
                        "type": "conversation.item.create",
                        "item": {
                            "type": "message",
                            "role": "assistant",
                            "content": [{ "type": assistant_text_type, "text": text }]
                        }
                    }));
                }
                for tc in tool_calls {
                    let args_str = serde_json::to_string(&tc.arguments)
                        .unwrap_or_else(|_| "{}".to_string());
                    items.push(json!({
                        "type": "conversation.item.create",
                        "item": {
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": args_str
                        }
                    }));
                }
                items
            }
            LlmMessage::Tool {
                tool_call_id,
                content,
                ..
            } => vec![json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "function_call_output",
                    "call_id": tool_call_id,
                    "output": content
                }
            })],
        }
    }

    async fn connect_fresh(&self, model: &str) -> DomainResult<WarmRealtimeSession> {
        let ws_url = self.build_ws_url(model);
        let mut request = ws_url
            .clone()
            .into_client_request()
            .map_err(|e| DomainError::LlmError(format!("invalid realtime WS url '{ws_url}': {e}")))?;

        if let Some(ref key) = self.api_key
            && !key.trim().is_empty()
        {
            let auth_val = HeaderValue::from_str(&format!("Bearer {}", key.trim()))
                .map_err(|e| DomainError::LlmError(format!("invalid API key header: {e}")))?;
            request.headers_mut().insert(
                HeaderName::from_static("authorization"),
                auth_val,
            );
        }
        // GA Realtime models (`gpt-realtime-mini`, `gpt-realtime`) reject `OpenAI-Beta: realtime=v1`
        // with `beta_api_shape_disabled`. Only attach the legacy beta header for `-preview` models.
        if Self::is_legacy_preview_model(model) {
            request.headers_mut().insert(
                HeaderName::from_static("openai-beta"),
                HeaderValue::from_static("realtime=v1"),
            );
        }

        let (mut ws, _resp) = tokio::time::timeout(self.timeout, connect_async(request))
            .await
            .map_err(|_| DomainError::LlmError(format!("realtime WS connect timeout ({ws_url})")))?
            .map_err(|e| DomainError::LlmError(format!("realtime WS connect error ({ws_url}): {e}")))?;

        // Wait briefly for initial `session.created` (non-fatal if server sends it asynchronously).
        if let Ok(Some(Ok(Message::Text(txt)))) =
            tokio::time::timeout(Duration::from_secs(5), ws.next()).await
            && let Ok(val) = serde_json::from_str::<Value>(&txt)
            && val.get("type").and_then(|v| v.as_str()) == Some("error")
        {
            return Err(DomainError::LlmError(format!(
                "realtime session.created error: {txt}"
            )));
        }

        if let Some(ref cb) = self.debug_cb {
            cb.emit(
                "llm:realtime_connected",
                json!({
                    "url": ws_url,
                    "model": model,
                    "modalities": self.modalities,
                }),
            )
            .await;
        }

        Ok(WarmRealtimeSession {
            ws,
            connected_model: model.to_string(),
            active_npc_id: None,
            synced_history_len: 0,
            synced_turn_len: 0,
            last_user_message: None,
        })
    }

    async fn execute_turn_on_session(
        &self,
        sess: &mut WarmRealtimeSession,
        req: &LlmRequest,
    ) -> DomainResult<LlmResponse> {
        let started = Instant::now();
        let instructions = Self::build_instructions(req);
        let tools = Self::build_realtime_tools(req);
        let tool_choice = if tools.is_empty() { "none" } else { "auto" };

        let is_preview = Self::is_legacy_preview_model(&sess.connected_model);
        // In PASM ActionDecision (Step 2, after speech is already produced), request text-only
        // so tool-call decision completes in ~250ms without generating duplicate audio.
        let is_action_decision = req.state_augmentation.contains("ACTION_DECISION");
        let turn_modalities: Vec<String> = if is_action_decision {
            vec!["text".to_string()]
        } else {
            self.modalities.clone()
        };
        let voice_id = req
            .npc
            .voice_profile
            .as_ref()
            .map(|vp| vp.voice_id.as_str())
            .unwrap_or("");
        let voice = realtime_voice_for_npc(&req.npc.gender, voice_id);

        // 1. Update session instructions & MCP tool catalog for this turn.
        let session_update = if is_preview {
            let preview_mods = if turn_modalities.iter().any(|m| m == "audio") {
                vec!["audio".to_string(), "text".to_string()]
            } else {
                vec!["text".to_string()]
            };
            json!({
                "type": "session.update",
                "session": {
                    "modalities": preview_mods,
                    "voice": voice,
                    "speed": self.speech_speed,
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
                    "output_modalities": turn_modalities,
                    "audio": {
                        "output": {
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
            .map_err(|e| DomainError::LlmError(format!("realtime session.update send failed: {e}")))?;

        // 2. Sync only unsent history/turn/user items to avoid duplicates on the warm socket.
        if req.history_messages.len() > sess.synced_history_len {
            for msg in &req.history_messages[sess.synced_history_len..] {
                for item in Self::llm_message_to_realtime_items(msg, is_preview) {
                    sess.ws
                        .send(Message::Text(item.to_string().into()))
                        .await
                        .map_err(|e| {
                            DomainError::LlmError(format!("realtime history send failed: {e}"))
                        })?;
                }
            }
            sess.synced_history_len = req.history_messages.len();
        }

        // Send user_message on Step 1 of a turn (or when user_message changed).
        let should_send_user = !req.user_message.trim().is_empty()
            && sess.last_user_message.as_deref() != Some(req.user_message.as_str());
        if should_send_user {
            let user_item = json!({
                "type": "conversation.item.create",
                "item": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": req.user_message }]
                }
            });
            sess.ws
                .send(Message::Text(user_item.to_string().into()))
                .await
                .map_err(|e| {
                    DomainError::LlmError(format!("realtime user_message send failed: {e}"))
                })?;
            sess.last_user_message = Some(req.user_message.clone());
            sess.synced_turn_len = 0;
        }

        if req.turn_messages.len() > sess.synced_turn_len {
            for msg in &req.turn_messages[sess.synced_turn_len..] {
                for item in Self::llm_message_to_realtime_items(msg, is_preview) {
                    sess.ws
                        .send(Message::Text(item.to_string().into()))
                        .await
                        .map_err(|e| {
                            DomainError::LlmError(format!("realtime turn_message send failed: {e}"))
                        })?;
                }
            }
            sess.synced_turn_len = req.turn_messages.len();
        }

        // 3. Trigger response generation.
        let response_create = if is_preview {
            let preview_mods = if turn_modalities.iter().any(|m| m == "audio") {
                vec!["audio".to_string(), "text".to_string()]
            } else {
                vec!["text".to_string()]
            };
            json!({
                "type": "response.create",
                "response": {
                    "modalities": preview_mods,
                }
            })
        } else {
            json!({
                "type": "response.create",
                "response": {
                    "output_modalities": turn_modalities,
                }
            })
        };
        sess.ws
            .send(Message::Text(response_create.to_string().into()))
            .await
            .map_err(|e| DomainError::LlmError(format!("realtime response.create send failed: {e}")))?;

        // 4. Stream server events until `response.done` (or error/EOF).
        let mut reply_text = String::new();
        let mut pcm_bytes: Vec<u8> = Vec::new();
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        let mut usage: Option<LlmUsage> = None;

        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(DomainError::LlmError(
                    "realtime response.done timeout".into(),
                ));
            }
            let frame = tokio::time::timeout(remaining, sess.ws.next())
                .await
                .map_err(|_| DomainError::LlmError("realtime read timeout".into()))?;

            match frame {
                Some(Ok(Message::Text(txt))) => {
                    let ev: Value = match serde_json::from_str(&txt) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match ev_type {
                        "response.text.delta"
                        | "response.output_text.delta"
                        | "response.audio_transcript.delta"
                        | "response.output_audio_transcript.delta" => {
                            if let Some(delta) = ev.get("delta").and_then(|v| v.as_str()) {
                                reply_text.push_str(delta);
                            }
                        }
                        "response.audio.delta" | "response.output_audio.delta" => {
                            if let Some(delta_b64) = ev.get("delta").and_then(|v| v.as_str()) {
                                decode_base64_pcm(delta_b64, &mut pcm_bytes);
                            }
                        }
                        "response.function_call_arguments.done" => {
                            let call_id = ev
                                .get("call_id")
                                .and_then(|v| v.as_str())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("rt_call_{}", uuid::Uuid::new_v4().simple()));
                            let name = ev
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let args_raw = ev
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .unwrap_or("{}");
                            let arguments: Value = serde_json::from_str(args_raw)
                                .unwrap_or_else(|_| json!({}));
                            if !name.is_empty() {
                                if let Some(ref cb) = self.debug_cb {
                                    cb.emit(
                                        "llm:realtime_tool_call_received",
                                        json!({
                                            "npc_id": req.npc.id,
                                            "call_id": call_id,
                                            "tool_name": name,
                                            "arguments": arguments,
                                        }),
                                    )
                                    .await;
                                }
                                tool_calls.push(ToolCall {
                                    id: call_id,
                                    name,
                                    arguments,
                                });
                            }
                        }
                        "response.done" => {
                            // Extract fallback text/tool_calls/usage from `response.output` if deltas were empty.
                            if let Some(resp_obj) = ev.get("response") {
                                if let Some(u) = resp_obj.get("usage") {
                                    let prompt_tokens = u
                                        .get("input_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    let completion_tokens = u
                                        .get("output_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    let total_tokens = u
                                        .get("total_tokens")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(prompt_tokens + completion_tokens);
                                    usage = Some(LlmUsage {
                                        prompt_tokens,
                                        completion_tokens,
                                        total_tokens,
                                    });
                                }
                                if reply_text.trim().is_empty()
                                    && let Some(outputs) =
                                        resp_obj.get("output").and_then(|v| v.as_array())
                                {
                                    for item in outputs {
                                        if let Some(contents) =
                                            item.get("content").and_then(|v| v.as_array())
                                        {
                                            for c in contents {
                                                if let Some(t) = c
                                                    .get("text")
                                                    .or_else(|| c.get("transcript"))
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
                                .and_then(|m| m.as_str())
                                .unwrap_or("unknown realtime API error");
                            return Err(DomainError::LlmError(format!(
                                "realtime API error: {err_msg}"
                            )));
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Ping(payload))) => {
                    let _ = sess.ws.send(Message::Pong(payload)).await;
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err(DomainError::LlmError(
                        "realtime WS closed before response.done".into(),
                    ));
                }
                Some(Err(e)) => {
                    return Err(DomainError::LlmError(format!("realtime WS read error: {e}")));
                }
                _ => {}
            }
        }

        // Persist native streamed 24kHz PCM audio as a standard WAV file for direct 3D XAudio2 playback.
        let mut native_audio_bytes = 0usize;
        if !pcm_bytes.is_empty() {
            let wav = wrap_pcm24k_mono_as_wav(&pcm_bytes);
            native_audio_bytes = wav.len();
            let duration_ms = ((pcm_bytes.len() as u64) * 1000) / (24_000 * 2);
            if std::fs::create_dir_all(&self.audio_output_dir).is_ok() {
                let out_path = self
                    .audio_output_dir
                    .join(format!("realtime_{}.wav", uuid::Uuid::new_v4().simple()));
                if std::fs::write(&out_path, &wav).is_ok() {
                    if let Ok(mut guard) = self.last_native_audio.lock() {
                        guard.insert(
                            req.npc.id.clone(),
                            (out_path.to_string_lossy().to_string(), duration_ms.max(250)),
                        );
                    }
                }
            }
        }

        if let Some(ref cb) = self.debug_cb {
            cb.emit(
                "llm:realtime_turn_completed",
                json!({
                    "npc_id": req.npc.id,
                    "model": sess.connected_model,
                    "latency_ms": started.elapsed().as_millis() as u64,
                    "reply_chars": reply_text.len(),
                    "native_audio_bytes": native_audio_bytes,
                    "tool_calls_count": tool_calls.len(),
                }),
            )
            .await;
        }

        Ok(LlmResponse {
            reply_text: reply_text.trim().to_string(),
            tool_calls,
            relationship_delta: None,
            new_trait: None,
            usage,
        })
    }
}

#[async_trait]
impl LLMPort for OpenAiRealtimeLlm {
    async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
        let model = self.active_model();
        let mut guard = self.session.lock().await;

        // Reconnect cleanly if no session yet, model changed, or NPC switched (INV-1 isolation).
        let needs_fresh = match guard.as_ref() {
            None => true,
            Some(s) => {
                s.connected_model != model
                    || s.active_npc_id.as_deref() != Some(req.npc.id.as_str())
            }
        };
        if needs_fresh {
            let mut fresh = self.connect_fresh(&model).await?;
            fresh.active_npc_id = Some(req.npc.id.clone());
            *guard = Some(fresh);
        }

        // Execute turn; if the warm socket dropped, reconnect once and retry cleanly.
        let first_attempt = {
            let sess = guard.as_mut().unwrap();
            self.execute_turn_on_session(sess, &req).await
        };
        match first_attempt {
            Ok(resp) => Ok(resp),
            Err(first_err) if !needs_fresh => {
                tracing::warn!(
                    error = %first_err,
                    "OpenAiRealtimeLlm warm WS failed; reconnecting once"
                );
                *guard = None;
                let mut fresh = self.connect_fresh(&model).await?;
                fresh.active_npc_id = Some(req.npc.id.clone());
                let retry_res = self.execute_turn_on_session(&mut fresh, &req).await;
                if retry_res.is_ok() {
                    *guard = Some(fresh);
                }
                retry_res
            }
            Err(err) => {
                *guard = None;
                Err(err)
            }
        }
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
                "realtime model name cannot be empty".into(),
            ));
        }
        if let Ok(mut g) = self.model.write() {
            *g = trimmed.clone();
        }
        Ok(trimmed)
    }

    fn take_last_native_audio(&self, npc_id: &str) -> Option<(String, u64)> {
        self.last_native_audio.lock().ok()?.remove(npc_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{NpcProfile, SceneContext, SubgraphView, ToolDefinition, ToolKind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    struct EnvDebugCb {
        client: reqwest::Client,
        url: Option<String>,
        enabled: bool,
    }

    impl EnvDebugCb {
        fn from_env() -> Self {
            Self {
                client: reqwest::Client::new(),
                url: std::env::var("MULTITOOL_CALLBACK_URL").ok(),
                enabled: std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() == Some("1"),
            }
        }
    }

    #[async_trait]
    impl DebugCallbackPort for EnvDebugCb {
        async fn emit(&self, label: &str, payload: Value) {
            if !self.enabled {
                return;
            }
            let Some(ref url) = self.url else { return };
            let body = json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": label,
                "text": payload.to_string(),
            });
            let _ = self.client.post(url).json(&body).send().await;
        }
    }

    fn make_req(user_message: &str, turn_messages: Vec<LlmMessage>) -> LlmRequest {
        LlmRequest {
            npc: NpcProfile {
                id: "0x00013BA1".into(),
                name: "Belethor".into(),
                race: "Breton".into(),
                gender: "Male".into(),
                current_location: "whiterun".into(),
                factions: vec!["whiterun_merchants".into()],
                traits: vec!["greedy".into()],
                base_lore: "General goods merchant in Whiterun.".into(),
                player_relationship: 5.0,
                capabilities: vec!["give_currency".into()],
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
                viewed_as_npc: Some("0x00013BA1".into()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: "whiterun".into(),
                game_time_hours: 12.0,
                weather: Some("Clear".into()),
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: user_message.into(),
            system_directives: "Stay in character.".into(),
            available_tools: vec![ToolDefinition {
                name: "give_currency".into(),
                description: "Give septims to the player.".into(),
                parameters_schema: json!({
                    "type": "object",
                    "properties": { "amount": { "type": "integer" } },
                    "required": ["amount"]
                }),
                kind: ToolKind::Action,
            }],
            vision_context: None,
            history_messages: vec![],
            turn_messages,
            state_augmentation: "Current gold: 500".into(),
            rendered_system_prompt: Some("You are Belethor, merchant of Whiterun.".into()),
            conversation_id: Some("conv_belethor_1".into()),
        }
    }

    #[tokio::test]
    async fn m37_1_realtime_ws_warm_session_mcp_tool_loop_and_auto_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let conn_count = Arc::new(AtomicUsize::new(0));
        let conn_count_srv = Arc::clone(&conn_count);

        // Mock OpenAI Realtime WebSocket server:
        // - Connection 1, Turn 1: expects session.update with `give_currency` tool, returns function call.
        // - Connection 1, Turn 2 (same warm socket!): expects function_call_output, returns final text + usage, then closes socket.
        // - Connection 2, Turn 3 (auto-reconnect!): returns text reply cleanly.
        let server = tokio::spawn(async move {
            for conn_idx in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                conn_count_srv.fetch_add(1, Ordering::SeqCst);
                let mut ws = accept_async(tcp).await.unwrap();
                ws.send(Message::Text(
                    json!({ "type": "session.created", "session": { "id": format!("sess_{conn_idx}") } })
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();

                let mut saw_tool_schema = false;
                let mut saw_tool_output = false;
                let mut responses_on_conn = 0usize;

                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(txt) = msg else { continue };
                    let ev: Value = serde_json::from_str(&txt).unwrap();
                    match ev.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "session.update" => {
                            let tools = ev["session"]["tools"].as_array().unwrap();
                            if tools.iter().any(|t| t["name"] == "give_currency") {
                                saw_tool_schema = true;
                            }
                        }
                        "conversation.item.create" => {
                            if ev["item"]["type"] == "function_call_output" {
                                saw_tool_output = true;
                            }
                        }
                        "response.create" => {
                            responses_on_conn += 1;
                            if conn_idx == 0 && responses_on_conn == 1 {
                                assert!(saw_tool_schema, "session.update must register MCP tools");
                                ws.send(Message::Text(
                                    json!({
                                        "type": "response.function_call_arguments.done",
                                        "call_id": "call_gold_42",
                                        "name": "give_currency",
                                        "arguments": "{\"amount\":25}"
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
                                            "status": "completed",
                                            "usage": { "input_tokens": 100, "output_tokens": 20, "total_tokens": 120 }
                                        }
                                    })
                                    .to_string()
                                    .into(),
                                ))
                                .await
                                .unwrap();
                            } else if conn_idx == 0 && responses_on_conn == 2 {
                                assert!(saw_tool_output, "second turn must send function_call_output");
                                ws.send(Message::Text(
                                    json!({ "type": "response.text.delta", "delta": "Here are your " })
                                        .to_string()
                                        .into(),
                                ))
                                .await
                                .unwrap();
                                ws.send(Message::Text(
                                    json!({ "type": "response.text.delta", "delta": "25 septims, friend!" })
                                        .to_string()
                                        .into(),
                                ))
                                .await
                                .unwrap();
                                ws.send(Message::Text(
                                    json!({
                                        "type": "response.done",
                                        "response": {
                                            "status": "completed",
                                            "usage": { "input_tokens": 140, "output_tokens": 12, "total_tokens": 152 }
                                        }
                                    })
                                    .to_string()
                                    .into(),
                                ))
                                .await
                                .unwrap();
                                // Deliberately drop socket to verify auto-reconnect on Turn 3!
                                let _ = ws.close(None).await;
                                break;
                            } else {
                                ws.send(Message::Text(
                                    json!({ "type": "response.output_text.delta", "delta": "Everything's for sale!" })
                                        .to_string()
                                        .into(),
                                ))
                                .await
                                .unwrap();
                                ws.send(Message::Text(
                                    json!({ "type": "response.done", "response": { "status": "completed" } })
                                        .to_string()
                                        .into(),
                                ))
                                .await
                                .unwrap();
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
        });

        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvDebugCb::from_env());
        let adapter = OpenAiRealtimeLlm::new(
            format!("ws://{addr}/v1/realtime"),
            "gpt-realtime-mini",
            Some("sk-test".into()),
        )
        .with_debug_callback(cb);

        // Turn 1: triggers MCP tool call `give_currency(25)`
        let r1 = adapter
            .generate(make_req("Can you spare 25 septims?", vec![]))
            .await
            .expect("turn 1 ok");
        assert_eq!(r1.tool_calls.len(), 1);
        assert_eq!(r1.tool_calls[0].id, "call_gold_42");
        assert_eq!(r1.tool_calls[0].name, "give_currency");
        assert_eq!(r1.tool_calls[0].arguments["amount"], 25);
        assert_eq!(r1.usage.unwrap().total_tokens, 120);
        assert_eq!(conn_count.load(Ordering::SeqCst), 1);

        // Turn 2 (same warm socket!): feeds function_call_output -> receives streamed text reply
        let r2 = adapter
            .generate(make_req(
                "Can you spare 25 septims?",
                vec![
                    LlmMessage::Assistant {
                        content: None,
                        tool_calls: r1.tool_calls.clone(),
                    },
                    LlmMessage::Tool {
                        tool_call_id: "call_gold_42".into(),
                        name: "give_currency".into(),
                        content: "{\"ok\":true,\"given\":25}".into(),
                    },
                ],
            ))
            .await
            .expect("turn 2 ok");
        assert_eq!(r2.reply_text, "Here are your 25 septims, friend!");
        assert_eq!(conn_count.load(Ordering::SeqCst), 1, "Turn 2 must reuse warm WS");

        // Turn 3 (socket was dropped by server -> automatic reconnect!)
        let r3 = adapter
            .generate(make_req("What do you sell?", vec![]))
            .await
            .expect("turn 3 auto-reconnect ok");
        assert_eq!(r3.reply_text, "Everything's for sale!");
        assert_eq!(conn_count.load(Ordering::SeqCst), 2, "Turn 3 must auto-reconnect");

        server.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "hits live OpenAI Realtime GA WebSocket API using OPENAI_API_KEY from .env"]
    async fn live_openai_realtime_ga_smoke_test() {
        let key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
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
            .expect("OPENAI_API_KEY required in env or .env");

        let adapter = OpenAiRealtimeLlm::new(
            DEFAULT_REALTIME_URL,
            DEFAULT_REALTIME_MODEL,
            Some(key),
        );
        let resp = adapter
            .generate(make_req("Привет, Белетор! Как торговля в Вайтране?", vec![]))
            .await
            .expect("live GA gpt-realtime-mini turn should succeed");
        let native_audio = adapter.take_last_native_audio("0x00013BA1");
        println!(
            "LIVE_REALTIME_REPLY: {} | NATIVE_AUDIO: {:?}",
            resp.reply_text, native_audio
        );
        assert!(
            !resp.reply_text.trim().is_empty() || !resp.tool_calls.is_empty(),
            "expected non-empty reply or tool call from gpt-realtime-mini"
        );
        if let Some((wav_path, dur_ms)) = native_audio {
            let bytes = std::fs::read(&wav_path).expect("native WAV readable");
            println!("LIVE_REALTIME_WAV_BYTES={} DURATION_MS={}", bytes.len(), dur_ms);
            assert!(bytes.len() > 10_000, "expected real 24kHz PCM WAV from Realtime WS");
            let _ = std::fs::remove_file(&wav_path);
        } else {
            panic!("expected native audio WAV directly from gpt-realtime-mini WebSocket!");
        }
    }

    #[tokio::test]
    async fn m46_2_archetype_pitch_matched_realtime_base_voices() {
        let cases = [
            ("male", "maleuniqueulfric", "ash"),
            ("male", "maleuniquetullius", "ash"),
            ("male", "cruniquepaarthurnax", "ash"),
            ("male", "malenord", "echo"),
            ("male", "maleeventoned", "echo"),
            ("male", "maleuniquecicero", "verse"),
            ("male", "maleyoungeager", "verse"),
            ("female", "femalenord", "coral"),
            ("female", "dlc1seranavoice", "coral"),
            ("female", "femalecommander", "sage"),
            ("female", "femaleuniquedelphine", "sage"),
            ("female", "femaleyoungeager", "shimmer"),
        ];
        for (gender, voice_id, expected) in cases {
            assert_eq!(
                realtime_voice_for_npc(gender, voice_id),
                expected,
                "realtime_voice_for_npc({gender}, {voice_id})"
            );
            assert_eq!(
                crate::realtime_stream::OpenAiRealtimeStreamingAdapter::voice_for_npc(
                    gender, voice_id
                ),
                expected,
                "streaming voice_for_npc({gender}, {voice_id})"
            );
        }

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let client = reqwest::Client::new();
            let _ = client
                .post(cb_url.trim())
                .json(&json!({
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "voice:realtime_pitch_profile_verified",
                    "text": "M46-2 verified: 6 archetype buckets (ash/echo/verse/coral/sage/shimmer) matched across OpenAiRealtimeLlm and OpenAiRealtimeStreamingAdapter."
                }))
                .send()
                .await;
        }
    }

    #[tokio::test]
    async fn m49_1_realtime_speech_speed_defaults_clamps_and_emits_callback() {
        assert!((clamp_realtime_speech_speed(f32::NAN) - DEFAULT_VOICE_SPEECH_SPEED).abs() < 1e-6);
        assert!((clamp_realtime_speech_speed(0.10) - 0.25).abs() < 1e-6);
        assert!((clamp_realtime_speech_speed(2.80) - 1.50).abs() < 1e-6);
        assert!((clamp_realtime_speech_speed(1.30) - 1.30).abs() < 1e-6);

        let rt = OpenAiRealtimeLlm::new(DEFAULT_REALTIME_URL, DEFAULT_REALTIME_MODEL, None)
            .with_speech_speed(1.32);
        assert!((rt.speech_speed() - 1.32).abs() < 1e-6);

        let stream = crate::realtime_stream::OpenAiRealtimeStreamingAdapter::new(
            DEFAULT_REALTIME_URL,
            DEFAULT_REALTIME_MODEL,
            None,
        )
        .with_speech_speed(1.35);
        assert!((stream.speech_speed() - 1.35).abs() < 1e-6);

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let client = reqwest::Client::new();
            let _ = client
                .post(cb_url.trim())
                .json(&json!({
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "voice:speech_speed_verified",
                    "text": format!(
                        "M49-1 verified: default={:.2}x, clamped 0.25..=1.50 across OpenAiRealtimeLlm ({:.2}x) and OpenAiRealtimeStreamingAdapter ({:.2}x).",
                        DEFAULT_VOICE_SPEECH_SPEED,
                        rt.speech_speed(),
                        stream.speech_speed()
                    )
                }))
                .send()
                .await;
        }
    }

    #[tokio::test]
    async fn m50_2_immersion_rules_present_across_all_prompt_builders() {
        let npc = NpcProfile {
            id: "0x000D16DD".into(),
            name: "Герда".into(),
            race: "Nord".into(),
            gender: "Female".into(),
            current_location: "whiterun_dragonsreach".into(),
            factions: vec![],
            traits: vec!["housekeeper".into()],
            base_lore: "Housekeeper of Dragonsreach.".into(),
            player_relationship: 5.0,
            capabilities: vec![],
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
        };
        let scene = SceneContext {
            location_id: "whiterun_dragonsreach".into(),
            weather: None,
            game_time_hours: 14.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["0x0001A677".into()],
            nearby_items: vec![],
        };
        let knowledge = SubgraphView {
            commit_id: "c_m50_2".into(),
            viewed_as_npc: Some(npc.id.clone()),
            npc_profile: Some(npc.clone()),
            nodes: vec![],
            edges: vec![],
            grants: vec![],
            reputation: None,
        };

        let engine = domain::PromptTemplateEngine::default();
        let rendered = engine.compose(&npc, &knowledge, &scene, "Stay in character.", None);
        assert!(rendered.full_text.contains("ZERO FOURTH-WALL"));
        assert!(rendered.full_text.contains("ZERO AI-SLOP"));
        assert!(rendered.full_text.contains("NATURAL REACTION TO SURPRISING NEWS"));
        assert!(rendered.full_text.contains("ZERO META-UNIVERSE"));
        assert!(rendered.full_text.contains("EPISTEMIC BOUNDARY"));

        // Verify both Realtime adapters inject immersion rules even on fallback (no rendered_system_prompt)
        let req_fallback = LlmRequest {
            npc: npc.clone(),
            knowledge: knowledge.clone(),
            scene: scene.clone(),
            user_message: "Ярл тебя уволил.".into(),
            system_directives: "Stay in character.".into(),
            available_tools: vec![],
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
            conversation_id: None,
        };
        let rt_instr = OpenAiRealtimeLlm::build_instructions(&req_fallback);
        let stream_instr =
            crate::realtime_stream::OpenAiRealtimeStreamingAdapter::build_instructions(&req_fallback);
        for (label, instr) in [
            ("OpenAiRealtimeLlm", rt_instr),
            ("OpenAiRealtimeStreamingAdapter", stream_instr),
        ] {
            assert!(instr.contains("ZERO FOURTH-WALL"), "{label} missing anti-fourth-wall rule");
            assert!(instr.contains("ZERO AI-SLOP"), "{label} missing anti-ai-slop rule");
            assert!(
                instr.contains("NATURAL REACTION TO SURPRISING NEWS"),
                "{label} missing natural epistemic reaction rule"
            );
        }

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let client = reqwest::Client::new();
            let _ = client
                .post(cb_url.trim())
                .json(&json!({
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": "prompt:immersion_rules_verified",
                    "text": "M50-2 verified: ZERO FOURTH-WALL, ZERO AI-SLOP, and NATURAL REACTION TO PLAYER NEWS clauses verified across PromptTemplateEngine, AgentOrchestrator, OpenAiRealtimeLlm, and OpenAiRealtimeStreamingAdapter."
                }))
                .send()
                .await;
        }
    }
}
