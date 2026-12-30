use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Utc;
use domain::DebugCallbackPort;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use uuid::Uuid;

const MAX_HISTORY_ENTRIES: usize = 100;

/// Configuration for the Harness-in-the-Loop OpenAI-compatible LLM bridge (M23-1, journal#433).
#[derive(Debug, Clone)]
pub struct HarnessLlmBridgeConfig {
    pub default_callback_url: Option<String>,
    pub public_base_url: Option<String>,
    pub dump_dir: PathBuf,
    pub timeout_secs: u64,
}

impl HarnessLlmBridgeConfig {
    pub fn from_env() -> Self {
        let default_callback_url = std::env::var("HARNESS_LLM_DEFAULT_CALLBACK_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("MULTITOOL_CALLBACK_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let public_base_url = std::env::var("HARNESS_LLM_PUBLIC_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim_end_matches('/').to_string());
        let dump_dir = std::env::var("HARNESS_LLM_DUMP_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("data/harness_llm"));
        let timeout_secs = std::env::var("HARNESS_LLM_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(300);

        Self {
            default_callback_url,
            public_base_url,
            dump_dir,
            timeout_secs,
        }
    }
}

/// Pure classification of an incoming OpenAI `/v1/chat/completions` payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClassifiedLlmRequest {
    pub role: String,
    pub npc_name: Option<String>,
    pub model: String,
    pub message_count: usize,
    pub tool_count: usize,
    pub user_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

fn truncate_utf8(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn extract_npc_name_from_system(system: &str) -> Option<String> {
    if let Some(rest) = system.strip_prefix("You are ") {
        if let Some(end) = rest.find(" (") {
            let name = rest[..end].trim();
            if !name.is_empty() && name.len() <= 80 {
                return Some(name.to_string());
            }
        }
    }
    for line in system.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("You are ") {
            let end = rest
                .find(" (")
                .or_else(|| rest.find(','))
                .or_else(|| rest.find('.'))
                .unwrap_or(rest.len());
            let name = rest[..end].trim();
            if !name.is_empty() && name.len() <= 80 {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn extract_npc_name_from_scribe_user(user: &str) -> Option<String> {
    for line in user.lines() {
        if let Some(rest) = line.trim().strip_prefix("NPC: ") {
            let name = rest.split(" @ ").next().unwrap_or(rest).trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Classify a raw OpenAI `/v1/chat/completions` JSON request without mutating any field.
pub fn classify_openai_request(raw: &serde_json::Value) -> ClassifiedLlmRequest {
    let model = raw
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let messages = raw
        .get("messages")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_count = raw
        .get("tools")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);

    let mut first_system = String::new();
    let mut last_user = String::new();
    let mut all_system = String::new();
    let mut all_user = String::new();

    for msg in &messages {
        let r = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let c = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if r == "system" {
            if first_system.is_empty() {
                first_system = c.to_string();
            }
            all_system.push_str(c);
            all_system.push('\n');
        } else if r == "user" {
            last_user = c.to_string();
            all_user.push_str(c);
            all_user.push('\n');
        }
    }

    let (role, npc_name) = if all_system.contains("World Consequence Director")
        || all_system.contains("Skyrim Global AI Consequence Director")
        || all_system.contains("consequence_director_draft")
    {
        (
            "consequence_director".to_string(),
            Some("World Consequence Director".to_string()),
        )
    } else if all_user
        .contains("Extract memories, relationship shift, and optional custom hud_memory_notice.")
        || all_system.contains("Memory Scribe")
        || all_system.contains("memory_scribe")
    {
        (
            "memory_scribe".to_string(),
            extract_npc_name_from_scribe_user(&all_user)
                .or_else(|| extract_npc_name_from_system(&first_system)),
        )
    } else if all_system.contains("worldview_opinion")
        || all_system.contains("subjective personal impression of a world event")
    {
        (
            "worldview_synthesizer".to_string(),
            extract_npc_name_from_system(&first_system),
        )
    } else {
        (
            "npc_dialogue".to_string(),
            extract_npc_name_from_system(&first_system),
        )
    };

    let conversation_id = raw
        .get("user")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    ClassifiedLlmRequest {
        role,
        npc_name,
        model,
        message_count: messages.len(),
        tool_count,
        user_preview: truncate_utf8(last_user.trim(), 200),
        conversation_id,
    }
}

/// Tool call submitted by a Harness agent via `POST /respond/{request_id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessToolCallInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

/// Body accepted by `POST /respond/{request_id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessLlmResponseInput {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<HarnessToolCallInput>,
    #[serde(default)]
    pub debug_notes: Option<String>,
    #[serde(default)]
    pub raw_openai_response: Option<serde_json::Value>,
}

/// Summary of an in-flight request waiting for a Harness agent response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingRequestSummary {
    pub request_id: String,
    pub created_at: String,
    pub role: String,
    pub npc_name: Option<String>,
    pub model: String,
    pub message_count: usize,
    pub tool_count: usize,
    pub request_file: String,
    pub respond_url: String,
    pub user_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

/// Completed or timed-out request entry kept in the bridge ring buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessLlmHistoryEntry {
    pub request_id: String,
    pub created_at: String,
    pub completed_at: String,
    pub status: String,
    pub role: String,
    pub npc_name: Option<String>,
    pub model: String,
    pub latency_ms: u64,
    pub has_content: bool,
    pub tool_call_count: usize,
    pub request_file: String,
    pub response_file: Option<String>,
    pub debug_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteRegistrationRequest {
    pub role: String,
    pub callback_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutesSnapshot {
    pub default_callback_url: Option<String>,
    pub routes: HashMap<String, String>,
}

struct PendingHarnessRequest {
    summary: PendingRequestSummary,
    tx: oneshot::Sender<HarnessLlmResponseInput>,
}

/// Shared state for the Harness-in-the-Loop OpenAI-compatible HTTP bridge.
pub struct HarnessLlmBridge {
    config: HarnessLlmBridgeConfig,
    http: reqwest::Client,
    pending: Mutex<HashMap<String, PendingHarnessRequest>>,
    requests_by_id: Mutex<HashMap<String, serde_json::Value>>,
    request_order: Mutex<VecDeque<String>>,
    history: Mutex<VecDeque<HarnessLlmHistoryEntry>>,
    routes: Mutex<HashMap<String, String>>,
    debug_cb: Option<Arc<dyn DebugCallbackPort>>,
}

impl HarnessLlmBridge {
    pub fn new(config: HarnessLlmBridgeConfig) -> Self {
        Self {
            config,
            http: reqwest::Client::new(),
            pending: Mutex::new(HashMap::new()),
            requests_by_id: Mutex::new(HashMap::new()),
            request_order: Mutex::new(VecDeque::new()),
            history: Mutex::new(VecDeque::new()),
            routes: Mutex::new(HashMap::new()),
            debug_cb: None,
        }
    }

    pub fn from_env() -> Self {
        Self::new(HarnessLlmBridgeConfig::from_env())
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = Some(cb);
        self
    }

    pub fn set_route(&self, role: impl Into<String>, callback_url: impl Into<String>) -> RoutesSnapshot {
        let mut routes = self.routes.lock().unwrap();
        routes.insert(role.into(), callback_url.into());
        RoutesSnapshot {
            default_callback_url: self.config.default_callback_url.clone(),
            routes: routes.clone(),
        }
    }

    pub fn remove_route(&self, role: &str) -> RoutesSnapshot {
        let mut routes = self.routes.lock().unwrap();
        routes.remove(role);
        RoutesSnapshot {
            default_callback_url: self.config.default_callback_url.clone(),
            routes: routes.clone(),
        }
    }

    pub fn routes_snapshot(&self) -> RoutesSnapshot {
        let routes = self.routes.lock().unwrap();
        RoutesSnapshot {
            default_callback_url: self.config.default_callback_url.clone(),
            routes: routes.clone(),
        }
    }

    fn resolve_callback_url(&self, role: &str) -> Option<String> {
        let routes = self.routes.lock().unwrap();
        routes
            .get(role)
            .cloned()
            .or_else(|| self.config.default_callback_url.clone())
    }

    async fn emit_callback(&self, role: &str, label: &str, payload: serde_json::Value) {
        if let Some(url) = self.resolve_callback_url(role) {
            let body = serde_json::json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": label,
                "text": payload.to_string(),
            });
            if let Err(err) = self.http.post(&url).json(&body).send().await {
                tracing::warn!(%url, %label, error = %err, "Failed to POST Harness LLM bridge callback");
            }
        } else if let Some(cb) = &self.debug_cb {
            cb.emit(label, payload).await;
        }
    }

    fn store_raw_request(&self, request_id: &str, raw: serde_json::Value) -> String {
        let _ = std::fs::create_dir_all(&self.config.dump_dir);
        let file_path = self
            .config
            .dump_dir
            .join(format!("{request_id}.request.json"));
        if let Ok(pretty) = serde_json::to_string_pretty(&raw) {
            let _ = std::fs::write(&file_path, pretty);
        }
        let abs_or_rel = std::fs::canonicalize(&file_path)
            .unwrap_or(file_path)
            .to_string_lossy()
            .to_string();

        let mut map = self.requests_by_id.lock().unwrap();
        let mut order = self.request_order.lock().unwrap();
        map.insert(request_id.to_string(), raw);
        order.push_back(request_id.to_string());
        while order.len() > MAX_HISTORY_ENTRIES {
            if let Some(old_id) = order.pop_front() {
                map.remove(&old_id);
            }
        }
        abs_or_rel
    }

    fn store_raw_response(&self, request_id: &str, resp: &serde_json::Value) -> Option<String> {
        let _ = std::fs::create_dir_all(&self.config.dump_dir);
        let file_path = self
            .config
            .dump_dir
            .join(format!("{request_id}.response.json"));
        if let Ok(pretty) = serde_json::to_string_pretty(resp) {
            if std::fs::write(&file_path, pretty).is_ok() {
                return Some(
                    std::fs::canonicalize(&file_path)
                        .unwrap_or(file_path)
                        .to_string_lossy()
                        .to_string(),
                );
            }
        }
        None
    }

    fn push_history(&self, entry: HarnessLlmHistoryEntry) {
        let mut history = self.history.lock().unwrap();
        history.push_back(entry);
        while history.len() > MAX_HISTORY_ENTRIES {
            history.pop_front();
        }
    }

    pub fn list_pending(&self) -> Vec<PendingRequestSummary> {
        self.pending
            .lock()
            .unwrap()
            .values()
            .map(|p| p.summary.clone())
            .collect()
    }

    pub fn get_raw_request(&self, request_id: &str) -> Option<serde_json::Value> {
        self.requests_by_id.lock().unwrap().get(request_id).cloned()
    }

    pub fn list_history(&self) -> Vec<HarnessLlmHistoryEntry> {
        self.history.lock().unwrap().iter().cloned().collect()
    }
}

/// Convert a Harness agent's response into a standard OpenAI `ChatCompletionResponse` JSON value.
pub fn build_openai_completion_response(
    request_id: &str,
    model: &str,
    input: &HarnessLlmResponseInput,
) -> (serde_json::Value, usize, bool) {
    if let Some(raw) = &input.raw_openai_response {
        let tool_count = raw
            .pointer("/choices/0/message/tool_calls")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let has_content = raw
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        return (raw.clone(), tool_count, has_content);
    }

    let tool_calls: Vec<serde_json::Value> = input
        .tool_calls
        .iter()
        .enumerate()
        .map(|(idx, tc)| {
            let call_id = tc
                .id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("call_{request_id}_{}", idx + 1));
            let args_str = match &tc.arguments {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Null => "{}".to_string(),
                other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
            };
            serde_json::json!({
                "id": call_id,
                "type": "function",
                "function": {
                    "name": tc.name,
                    "arguments": args_str,
                }
            })
        })
        .collect();

    let tool_count = tool_calls.len();
    let has_content = input
        .content
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let finish_reason = if tool_count > 0 { "tool_calls" } else { "stop" };

    let mut message = serde_json::Map::new();
    message.insert("role".into(), serde_json::Value::String("assistant".into()));
    message.insert(
        "content".into(),
        match &input.content {
            Some(c) => serde_json::Value::String(c.clone()),
            None => serde_json::Value::Null,
        },
    );
    if !tool_calls.is_empty() {
        message.insert("tool_calls".into(), serde_json::Value::Array(tool_calls));
    }

    let resp = serde_json::json!({
        "id": format!("chatcmpl-{request_id}"),
        "object": "chat.completion",
        "created": Utc::now().timestamp(),
        "model": model,
        "choices": [
            {
                "index": 0,
                "message": serde_json::Value::Object(message),
                "finish_reason": finish_reason,
            }
        ],
        "usage": {
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "total_tokens": 0
        }
    });

    (resp, tool_count, has_content)
}

async fn handle_chat_completions(
    State(bridge): State<Arc<HarnessLlmBridge>>,
    headers: HeaderMap,
    Json(raw_request): Json<serde_json::Value>,
) -> impl IntoResponse {
    let started = Instant::now();
    let created_at = Utc::now().to_rfc3339();
    let request_id = format!("hllm_{}", &Uuid::new_v4().simple().to_string()[..12]);
    let classified = classify_openai_request(&raw_request);
    let request_file = bridge.store_raw_request(&request_id, raw_request);

    let base_url = bridge
        .config
        .public_base_url
        .clone()
        .or_else(|| {
            headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .map(|host| format!("http://{host}/harness-llm"))
        })
        .unwrap_or_else(|| "http://127.0.0.1:17421/harness-llm".to_string());
    let respond_url = format!("{}/respond/{request_id}", base_url.trim_end_matches('/'));

    let conversation_id = headers
        .get("x-conversation-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| classified.conversation_id.clone());

    let summary = PendingRequestSummary {
        request_id: request_id.clone(),
        created_at: created_at.clone(),
        role: classified.role.clone(),
        npc_name: classified.npc_name.clone(),
        model: classified.model.clone(),
        message_count: classified.message_count,
        tool_count: classified.tool_count,
        request_file: request_file.clone(),
        respond_url: respond_url.clone(),
        user_preview: classified.user_preview.clone(),
        conversation_id: conversation_id.clone(),
    };

    let (tx, rx) = oneshot::channel::<HarnessLlmResponseInput>();
    {
        let mut pending = bridge.pending.lock().unwrap();
        pending.insert(
            request_id.clone(),
            PendingHarnessRequest {
                summary: summary.clone(),
                tx,
            },
        );
    }

    tracing::info!(
        %request_id,
        role = %classified.role,
        npc_name = ?classified.npc_name,
        messages = classified.message_count,
        tools = classified.tool_count,
        "Harness LLM Bridge queued /v1/chat/completions request"
    );

    bridge
        .emit_callback(
            &classified.role,
            "harness_llm:request",
            serde_json::json!({
                "request_id": request_id,
                "role": classified.role,
                "npc_name": classified.npc_name,
                "model": classified.model,
                "message_count": classified.message_count,
                "tool_count": classified.tool_count,
                "request_file": request_file,
                "respond_url": respond_url,
                "user_preview": classified.user_preview,
                "conversation_id": conversation_id,
            }),
        )
        .await;

    let timeout = Duration::from_secs(bridge.config.timeout_secs);
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(input)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let (openai_resp, tool_call_count, has_content) =
                build_openai_completion_response(&request_id, &classified.model, &input);
            let response_file = bridge.store_raw_response(&request_id, &openai_resp);

            bridge.push_history(HarnessLlmHistoryEntry {
                request_id: request_id.clone(),
                created_at,
                completed_at: Utc::now().to_rfc3339(),
                status: "completed".into(),
                role: classified.role.clone(),
                npc_name: classified.npc_name.clone(),
                model: classified.model.clone(),
                latency_ms,
                has_content,
                tool_call_count,
                request_file,
                response_file,
                debug_notes: input.debug_notes.clone(),
                conversation_id: conversation_id.clone(),
            });

            bridge
                .emit_callback(
                    &classified.role,
                    "harness_llm:responded",
                    serde_json::json!({
                        "request_id": request_id,
                        "role": classified.role,
                        "npc_name": classified.npc_name,
                        "latency_ms": latency_ms,
                        "tool_call_count": tool_call_count,
                        "has_content": has_content,
                    }),
                )
                .await;

            (StatusCode::OK, Json(openai_resp))
        }
        Ok(Err(_)) | Err(_) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            {
                let mut pending = bridge.pending.lock().unwrap();
                pending.remove(&request_id);
            }
            bridge.push_history(HarnessLlmHistoryEntry {
                request_id: request_id.clone(),
                created_at,
                completed_at: Utc::now().to_rfc3339(),
                status: "timeout".into(),
                role: classified.role.clone(),
                npc_name: classified.npc_name.clone(),
                model: classified.model.clone(),
                latency_ms,
                has_content: false,
                tool_call_count: 0,
                request_file,
                response_file: None,
                debug_notes: Some(format!(
                    "Timed out after {}s waiting for Harness agent response",
                    bridge.config.timeout_secs
                )),
                conversation_id,
            });

            bridge
                .emit_callback(
                    &classified.role,
                    "harness_llm:timeout",
                    serde_json::json!({
                        "request_id": request_id,
                        "role": classified.role,
                        "npc_name": classified.npc_name,
                        "timeout_secs": bridge.config.timeout_secs,
                        "latency_ms": latency_ms,
                    }),
                )
                .await;

            (
                StatusCode::GATEWAY_TIMEOUT,
                Json(serde_json::json!({
                    "error": {
                        "message": format!("Harness LLM bridge timed out waiting for response to {request_id}"),
                        "type": "harness_bridge_timeout",
                        "code": "timeout"
                    }
                })),
            )
        }
    }
}

async fn handle_respond(
    State(bridge): State<Arc<HarnessLlmBridge>>,
    Path(request_id): Path<String>,
    Json(input): Json<HarnessLlmResponseInput>,
) -> impl IntoResponse {
    let pending_entry = {
        let mut pending = bridge.pending.lock().unwrap();
        pending.remove(&request_id)
    };
    let Some(entry) = pending_entry else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("No pending request with id '{request_id}'")
            })),
        );
    };
    if entry.tx.send(input).is_err() {
        return (
            StatusCode::GONE,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("Requester for '{request_id}' already disconnected")
            })),
        );
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "request_id": request_id,
            "role": entry.summary.role,
        })),
    )
}

async fn handle_pending(State(bridge): State<Arc<HarnessLlmBridge>>) -> impl IntoResponse {
    Json(serde_json::json!({
        "pending": bridge.list_pending(),
    }))
}

async fn handle_get_request(
    State(bridge): State<Arc<HarnessLlmBridge>>,
    Path(request_id): Path<String>,
) -> impl IntoResponse {
    match bridge.get_raw_request(&request_id) {
        Some(raw) => (StatusCode::OK, Json(raw)),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("Request '{request_id}' not found")
            })),
        ),
    }
}

async fn handle_history(State(bridge): State<Arc<HarnessLlmBridge>>) -> impl IntoResponse {
    Json(serde_json::json!({
        "history": bridge.list_history(),
    }))
}

async fn handle_get_routes(State(bridge): State<Arc<HarnessLlmBridge>>) -> impl IntoResponse {
    Json(bridge.routes_snapshot())
}

async fn handle_post_route(
    State(bridge): State<Arc<HarnessLlmBridge>>,
    Json(req): Json<RouteRegistrationRequest>,
) -> impl IntoResponse {
    if req.role.trim().is_empty() || req.callback_url.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Both 'role' and 'callback_url' must be non-empty"
            })),
        );
    }
    let snapshot = bridge.set_route(req.role.trim(), req.callback_url.trim());
    (StatusCode::OK, Json(serde_json::to_value(snapshot).unwrap()))
}

async fn handle_delete_route(
    State(bridge): State<Arc<HarnessLlmBridge>>,
    Path(role): Path<String>,
) -> impl IntoResponse {
    let snapshot = bridge.remove_route(&role);
    (StatusCode::OK, Json(serde_json::to_value(snapshot).unwrap()))
}

/// Build the OpenAI-compatible Harness LLM Bridge router.
/// Mount under `/harness-llm` on sidecar (`POST /harness-llm/v1/chat/completions`, etc.)
/// or directly at root in standalone `harness-llm-bridge` mode.
pub fn harness_llm_router(bridge: Arc<HarnessLlmBridge>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(handle_chat_completions))
        .route("/respond/{request_id}", post(handle_respond))
        .route("/pending", get(handle_pending))
        .route("/requests/{request_id}", get(handle_get_request))
        .route("/history", get(handle_history))
        .route("/routes", get(handle_get_routes).post(handle_post_route))
        .route("/routes/{role}", delete(handle_delete_route))
        .with_state(bridge)
}

/// Env-gated wrapper mounting `harness_llm_router` under `/harness-llm` only when enabled
/// (`HARNESS_LLM_BRIDGE=1` or `MULTITOOL_DEBUG_MODE=1`). Returns an empty router when disabled.
pub fn maybe_harness_llm_router(bridge: Arc<HarnessLlmBridge>, enabled: bool) -> Router {
    if enabled {
        Router::new().nest("/harness-llm", harness_llm_router(bridge))
    } else {
        Router::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_llm::OpenAiCompatibleLlm;
    use domain::{
        LLMPort, LlmRequest, NpcProfile, SceneContext, SubgraphView, ToolDefinition,
    };
    use tokio::net::TcpListener;

    fn sample_npc(name: &str) -> NpcProfile {
        NpcProfile {
            id: "0x0001A66A".into(),
            name: name.into(),
            race: "Redguard".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec!["whiterun_citizens".into()],
            traits: vec!["honorable".into()],
            base_lore: "Former mercenary living in Whiterun.".into(),
            player_relationship: 10.0,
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
        }
    }

    fn sample_llm_request(npc_name: &str, user_msg: &str, tools: Vec<ToolDefinition>) -> LlmRequest {
        LlmRequest {
            npc: sample_npc(npc_name),
            knowledge: SubgraphView {
                commit_id: "c1".into(),
                viewed_as_npc: Some("0x0001A66A".into()),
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
            user_message: user_msg.into(),
            system_directives: "Stay in character.".into(),
            available_tools: tools,
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
            conversation_id: None,
        }
    }

    async fn spawn_mock_callback_sink() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = received.clone();
        let app = Router::new().route(
            "/cb",
            post(move |Json(body): Json<serde_json::Value>| {
                let rec = rec_clone.clone();
                async move {
                    rec.lock().unwrap().push(body);
                    StatusCode::OK
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/cb"), received)
    }

    #[test]
    fn classify_identifies_director_scribe_and_npc_roles() {
        let director_req = serde_json::json!({
            "model": "gpt-4o-mini",
            "messages": [
                { "role": "system", "content": "You are World Consequence Director (System Unknown).\n..." },
                { "role": "user", "content": "Recipient: James\nEvent: murder in markarth" }
            ]
        });
        let c = classify_openai_request(&director_req);
        assert_eq!(c.role, "consequence_director");
        assert_eq!(c.npc_name.as_deref(), Some("World Consequence Director"));

        let scribe_req = serde_json::json!({
            "model": "gpt-4o-mini",
            "messages": [
                { "role": "system", "content": "You are Amren (Unknown Unknown)." },
                { "role": "user", "content": "NPC: Amren @ whiterun\nPlayer said: \"Привет\"\nAmren replied: \"Здравствуй\"\nExtract memories, relationship shift, and optional custom hud_memory_notice." }
            ]
        });
        let c = classify_openai_request(&scribe_req);
        assert_eq!(c.role, "memory_scribe");
        assert_eq!(c.npc_name.as_deref(), Some("Amren"));

        let npc_req = serde_json::json!({
            "model": "gpt-4o-mini",
            "messages": [
                { "role": "system", "content": "You are Amren (Redguard Male).\nLocation: whiterun" },
                { "role": "user", "content": "Привет, Амрен!" }
            ],
            "tools": [{ "type": "function", "function": { "name": "look_at" } }]
        });
        let c = classify_openai_request(&npc_req);
        assert_eq!(c.role, "npc_dialogue");
        assert_eq!(c.npc_name.as_deref(), Some("Amren"));
        assert_eq!(c.tool_count, 1);
        assert_eq!(c.user_preview, "Привет, Амрен!");
    }

    #[test]
    fn build_openai_response_serializes_content_and_tool_calls() {
        let input = HarnessLlmResponseInput {
            content: Some("Держи клинок.".into()),
            tool_calls: vec![HarnessToolCallInput {
                id: Some("call_1".into()),
                name: "look_at".into(),
                arguments: serde_json::json!({ "target": "player" }),
            }],
            debug_notes: Some("Prompt looks clean".into()),
            raw_openai_response: None,
        };
        let (resp, tc_count, has_content) =
            build_openai_completion_response("hllm_test1", "gpt-4o-mini", &input);
        assert_eq!(tc_count, 1);
        assert!(has_content);
        assert_eq!(resp["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(resp["choices"][0]["message"]["content"], "Держи клинок.");
        assert_eq!(
            resp["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "look_at"
        );
        assert_eq!(
            resp["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            r#"{"target":"player"}"#
        );
    }

    #[tokio::test]
    async fn m23_1_real_openai_compatible_llm_roundtrip_text_tools_and_per_role_routing() {
        let (npc_cb_url, npc_cb_events) = spawn_mock_callback_sink().await;
        let (director_cb_url, director_cb_events) = spawn_mock_callback_sink().await;

        let dump_dir = std::env::temp_dir().join(format!("hllm_test_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(HarnessLlmBridge::new(HarnessLlmBridgeConfig {
            default_callback_url: Some(director_cb_url.clone()),
            public_base_url: None,
            dump_dir: dump_dir.clone(),
            timeout_secs: 15,
        }));
        bridge.set_route("npc_dialogue", npc_cb_url.clone());

        let app = Router::new().nest("/harness-llm", harness_llm_router(bridge.clone()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let llm = OpenAiCompatibleLlm::new(
            format!("http://{addr}/harness-llm/v1"),
            "gpt-4o-mini",
            Some("test-key".into()),
        );

        // 1) Fire an NPC dialogue call with a tool schema via the REAL OpenAiCompatibleLlm
        let npc_req = sample_llm_request(
            "Amren",
            "Привет, Амрен! Как дела?",
            vec![ToolDefinition {
                name: "look_at".into(),
                description: "Look at target".into(),
                parameters_schema: serde_json::json!({
                    "type": "object",
                    "properties": { "target": { "type": "string" } },
                    "required": ["target"]
                }),
                kind: domain::ToolKind::default(),
            }],
        );
        let llm_handle = tokio::spawn(async move { llm.generate(npc_req).await });

        // Wait until npc_cb_events receives [callback:harness_llm:request]
        let mut req_payload: Option<serde_json::Value> = None;
        for _ in 0..50 {
            let evs = npc_cb_events.lock().unwrap().clone();
            if let Some(ev) = evs.iter().find(|e| e["label"] == "harness_llm:request") {
                req_payload = Some(serde_json::from_str(ev["text"].as_str().unwrap()).unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let req_payload = req_payload.expect("npc_dialogue callback should arrive on npc route");
        assert_eq!(req_payload["role"], "npc_dialogue");
        assert_eq!(req_payload["npc_name"], "Amren");
        assert_eq!(req_payload["tool_count"], 1);
        // Director sink must NOT have received the npc_dialogue request
        assert!(director_cb_events.lock().unwrap().is_empty());

        // Verify lossless raw JSON dump on disk matches OpenAI wire schema
        let req_file = req_payload["request_file"].as_str().unwrap();
        let raw_on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(req_file).unwrap()).unwrap();
        assert_eq!(raw_on_disk["model"], "gpt-4o-mini");
        assert_eq!(raw_on_disk["tools"][0]["function"]["name"], "look_at");

        // Respond as the Harness NPC agent with both content and a tool call
        let respond_url = req_payload["respond_url"].as_str().unwrap();
        let client = reqwest::Client::new();
        let resp = client
            .post(respond_url)
            .json(&serde_json::json!({
                "content": "Привет, друг! В Вайтране спокойно.",
                "tool_calls": [
                    { "id": "call_look_1", "name": "look_at", "arguments": { "target": "player" } }
                ],
                "debug_notes": "Verified exact Russian prompt + look_at tool schema"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let llm_out = llm_handle.await.unwrap().expect("OpenAiCompatibleLlm should parse bridge response");
        assert_eq!(llm_out.reply_text, "Привет, друг! В Вайтране спокойно.");
        assert_eq!(llm_out.tool_calls.len(), 1);
        assert_eq!(llm_out.tool_calls[0].name, "look_at");
        assert_eq!(llm_out.tool_calls[0].arguments["target"], "player");

        // Verify history recorded latency & debug_notes
        let hist = bridge.list_history();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].status, "completed");
        assert_eq!(hist[0].role, "npc_dialogue");
        assert_eq!(hist[0].tool_call_count, 1);

        // 2) Fire a Consequence Director call -> should route to default (director) callback URL
        let llm2 = OpenAiCompatibleLlm::new(
            format!("http://{addr}/harness-llm/v1"),
            "gpt-4o-mini",
            None,
        );
        let mut dir_req = sample_llm_request(
            "World Consequence Director",
            "Recipient: James\nEvent: murder",
            vec![],
        );
        dir_req.npc.race = "System".into();
        let dir_handle = tokio::spawn(async move { llm2.generate(dir_req).await });

        let mut dir_payload: Option<serde_json::Value> = None;
        for _ in 0..50 {
            let evs = director_cb_events.lock().unwrap().clone();
            if let Some(ev) = evs.iter().find(|e| e["label"] == "harness_llm:request") {
                dir_payload = Some(serde_json::from_str(ev["text"].as_str().unwrap()).unwrap());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let dir_payload = dir_payload.expect("consequence_director callback should arrive on default route");
        assert_eq!(dir_payload["role"], "consequence_director");

        client
            .post(dir_payload["respond_url"].as_str().unwrap())
            .json(&serde_json::json!({
                "content": "{\"summary\":\"Director reply\"}"
            }))
            .send()
            .await
            .unwrap();
        let dir_out = dir_handle.await.unwrap().unwrap();
        assert_eq!(dir_out.reply_text, "{\"summary\":\"Director reply\"}");

        // Also forward a real proof event to MULTITOOL_CALLBACK_URL if running under Debug Pipeline
        if let Ok(live_cb) = std::env::var("MULTITOOL_CALLBACK_URL") {
            if !live_cb.trim().is_empty() {
                let _ = client
                    .post(&live_cb)
                    .json(&serde_json::json!({
                        "uuid": Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": "harness_llm:responded",
                        "text": serde_json::json!({
                            "request_id": dir_payload["request_id"],
                            "role": "consequence_director",
                            "verified_in_test": true,
                            "history_count": bridge.list_history().len(),
                        }).to_string(),
                    }))
                    .send()
                    .await;
            }
        }

        let _ = std::fs::remove_dir_all(&dump_dir);
    }

    #[tokio::test]
    async fn m23_1_timeout_returns_504_and_emits_timeout_callback() {
        let (cb_url, cb_events) = spawn_mock_callback_sink().await;
        let dump_dir = std::env::temp_dir().join(format!("hllm_timeout_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(HarnessLlmBridge::new(HarnessLlmBridgeConfig {
            default_callback_url: Some(cb_url),
            public_base_url: None,
            dump_dir: dump_dir.clone(),
            timeout_secs: 1,
        }));
        let app = harness_llm_router(bridge.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let llm = OpenAiCompatibleLlm::new(format!("http://{addr}/v1"), "gpt-4o-mini", None);
        let err = llm
            .generate(sample_llm_request("Amren", "Anyone home?", vec![]))
            .await
            .expect_err("Should fail with HTTP 504 on timeout");
        let msg = err.to_string();
        assert!(msg.contains("504"), "Expected HTTP 504 error, got: {msg}");

        let evs = cb_events.lock().unwrap().clone();
        assert!(
            evs.iter().any(|e| e["label"] == "harness_llm:timeout"),
            "Expected harness_llm:timeout callback, got: {evs:?}"
        );
        let hist = bridge.list_history();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].status, "timeout");
        assert!(bridge.list_pending().is_empty());

        let _ = std::fs::remove_dir_all(&dump_dir);
    }

    #[tokio::test]
    async fn m23_1_routes_http_crud() {
        let dump_dir = std::env::temp_dir().join(format!("hllm_routes_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(HarnessLlmBridge::new(HarnessLlmBridgeConfig {
            default_callback_url: Some("http://127.0.0.1:9999/default".into()),
            public_base_url: None,
            dump_dir: dump_dir.clone(),
            timeout_secs: 5,
        }));
        let app = harness_llm_router(bridge);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let post_resp: RoutesSnapshot = client
            .post(format!("http://{addr}/routes"))
            .json(&serde_json::json!({
                "role": "npc_dialogue",
                "callback_url": "http://127.0.0.1:50642/callback/npc-slave"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            post_resp.routes.get("npc_dialogue").map(String::as_str),
            Some("http://127.0.0.1:50642/callback/npc-slave")
        );

        let get_resp: RoutesSnapshot = client
            .get(format!("http://{addr}/routes"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(get_resp.routes.len(), 1);

        let del_resp: RoutesSnapshot = client
            .delete(format!("http://{addr}/routes/npc_dialogue"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(del_resp.routes.is_empty());

        let _ = std::fs::remove_dir_all(&dump_dir);
    }

    #[tokio::test]
    async fn m23_2_env_gated_mount_404_when_disabled_200_when_enabled() {
        let dump_dir = std::env::temp_dir().join(format!("hllm_gate_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(HarnessLlmBridge::new(HarnessLlmBridgeConfig {
            default_callback_url: None,
            public_base_url: None,
            dump_dir: dump_dir.clone(),
            timeout_secs: 5,
        }));

        // Disabled -> /harness-llm/routes returns 404
        let disabled_app = maybe_harness_llm_router(bridge.clone(), false);
        let l1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a1 = l1.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(l1, disabled_app).await;
        });

        let client = reqwest::Client::new();
        let r1 = client
            .get(format!("http://{a1}/harness-llm/routes"))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::NOT_FOUND);

        // Enabled -> /harness-llm/routes returns 200
        let enabled_app = maybe_harness_llm_router(bridge, true);
        let l2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a2 = l2.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(l2, enabled_app).await;
        });

        let r2 = client
            .get(format!("http://{a2}/harness-llm/routes"))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dump_dir);
    }
}
