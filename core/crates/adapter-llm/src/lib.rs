pub mod realtime;
pub mod realtime_stream;
pub use realtime::{DEFAULT_REALTIME_MODEL, DEFAULT_REALTIME_URL, OpenAiRealtimeLlm};
pub use realtime_stream::{
    OpenAiRealtimeStreamingAdapter, StreamingVoiceTurnResult, extract_pcm_and_resample_to_24k,
};

use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, LLMPort, LlmMessage, LlmRequest, LlmResponse,
    LlmUsage, ToolCall,
};
use serde::{Deserialize, Serialize};
use std::sync::RwLock;
use std::time::Duration;

/// Default HTTP request timeout (120s) so local Ollama cold-starts never time out prematurely (M25-1).
pub const DEFAULT_LLM_TIMEOUT_SECS: u64 = 120;

/// Metadata for a locally installed Ollama model returned by `GET /api/tags` (M25-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaModelInfo {
    pub name: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Deserialize)]
struct OllamaTagsResponse {
    #[serde(default)]
    models: Vec<OllamaModelInfo>,
}

/// Lightweight client for local Ollama server discovery & health checks (M25-1, journal#491).
#[derive(Clone)]
pub struct OllamaClient {
    client: reqwest::Client,
    host: String,
}

impl OllamaClient {
    pub fn new(host: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            host: host.into().trim_end_matches('/').to_string(),
        }
    }

    /// Returns the OpenAI-compatible `/v1` base URL for this Ollama host (e.g. `http://127.0.0.1:11434/v1`).
    pub fn openai_base_url(&self) -> String {
        if self.host.ends_with("/v1") {
            self.host.clone()
        } else {
            format!("{}/v1", self.host)
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Queries `GET {host}/api/tags` and returns all installed local Ollama models.
    pub async fn list_models(&self) -> DomainResult<Vec<OllamaModelInfo>> {
        let base = self.host.trim_end_matches("/v1");
        let url = format!("{base}/api/tags");
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| DomainError::LlmError(format!("Ollama unreachable at {url}: {e}")))?;
        if !resp.status().is_success() {
            return Err(DomainError::LlmError(format!(
                "Ollama /api/tags HTTP {}",
                resp.status()
            )));
        }
        let parsed: OllamaTagsResponse = resp
            .json()
            .await
            .map_err(|e| DomainError::LlmError(format!("Ollama /api/tags parse error: {e}")))?;
        Ok(parsed.models)
    }

    /// Checks whether Ollama is alive and optionally emits `llm:ollama_health_checked` callback.
    pub async fn health_check(&self, debug_cb: Option<&dyn DebugCallbackPort>) -> bool {
        let result = self.list_models().await;
        let (ok, count) = match &result {
            Ok(models) => (true, models.len()),
            Err(_) => (false, 0),
        };
        if let Some(cb) = debug_cb {
            cb.emit(
                "llm:ollama_health_checked",
                serde_json::json!({
                    "host": self.host,
                    "reachable": ok,
                    "model_count": count,
                }),
            )
            .await;
        }
        ok
    }
}

/// OpenAI-compatible HTTP adapter (works with local llama.cpp server, Ollama, LM Studio, OpenRouter, OpenAI).
pub struct OpenAiCompatibleLlm {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: RwLock<String>,
}

impl OpenAiCompatibleLlm {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>, api_key: Option<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(DEFAULT_LLM_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let model_raw = model.into();
        let model_str = if model_raw.trim().eq_ignore_ascii_case("gpt-5-nano")
            || model_raw.trim().eq_ignore_ascii_case("gpt-4.1-nano")
        {
            tracing::warn!(
                old_model = %model_raw,
                "Deprecated OpenAI model (HTTP 404); auto-migrating to `gpt-5.4-nano`"
            );
            "gpt-5.4-nano".to_string()
        } else {
            model_raw
        };
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: RwLock::new(model_str),
        }
    }

    /// Convenience constructor for a local Ollama server (`host` e.g. `http://127.0.0.1:11434`).
    /// M34-1 (journal#644): Uses no read timeout by default (unless `LLM_TIMEOUT_SECS` is set > 0)
    /// because local Ollama on consumer GPUs can legitimately exceed 60-120s under long context.
    pub fn ollama(host: impl Into<String>, model: impl Into<String>) -> Self {
        let oc = OllamaClient::new(host);
        let timeout_secs = std::env::var("LLM_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let base = Self::new(oc.openai_base_url(), model, None);
        if timeout_secs == 0 {
            base.without_timeout()
        } else {
            base.with_timeout(Duration::from_secs(timeout_secs))
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        if let Ok(c) = reqwest::Client::builder().timeout(timeout).build() {
            self.client = c;
        }
        self
    }

    /// Removes the HTTP read timeout (for local Ollama inference, M34-1 / journal#644).
    pub fn without_timeout(mut self) -> Self {
        if let Ok(c) = reqwest::Client::builder().build() {
            self.client = c;
        }
        self
    }

    fn build_system_prompt(req: &LlmRequest) -> String {
        if let Some(rendered) = &req.rendered_system_prompt
            && !rendered.trim().is_empty()
        {
            return rendered.clone();
        }
        // M24-2 (journal#443): System agents (Memory Scribe, Consequence Director, etc.) must NOT
        // be wrapped in a fake RPG NPC persona ("You are ... (System Unknown)\nLocation: ...").
        if req.npc.race.eq_ignore_ascii_case("System") {
            return format!("System Agent: {}\n{}", req.npc.name, req.system_directives);
        }
        let facts: Vec<String> = req
            .knowledge
            .nodes
            .iter()
            .map(|n| format!("- [{}] {}: {}", format!("{:?}", n.kind).to_lowercase(), n.label, n.summary))
            .collect();

        format!(
            "You are {name} ({race} {gender}).\nLocation: {loc}\nTraits: {traits}\nRelationship with player: {rel:.1}/100\nBase Lore: {lore}\n\nYour known world facts (STRICT ACL — do not mention anything outside this list):\n{facts}\n\nDirectives: {dir}",
            name = domain::spoken_npc_name(&req.npc.name),
            race = req.npc.race,
            gender = req.npc.gender,
            loc = req.scene.location_id,
            traits = req.npc.traits.join(", "),
            rel = req.npc.player_relationship,
            lore = req.npc.base_lore,
            facts = facts.join("\n"),
            dir = req.system_directives,
        )
    }
}

#[derive(Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<OpenAiTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<String>,
}

#[derive(Serialize)]
struct ChatMessage {
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<OutboundToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Serialize)]
struct OutboundToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: OutboundToolCallFunction,
}

#[derive(Serialize)]
struct OutboundToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Serialize)]
struct OpenAiTool {
    #[serde(rename = "type")]
    kind: String,
    function: OpenAiFunction,
}

#[derive(Serialize)]
struct OpenAiFunction {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatResponseMessage,
}

#[derive(Deserialize)]
struct ChatResponseMessage {
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<OpenAiToolCall>,
}

#[derive(Deserialize)]
struct OpenAiToolCall {
    id: String,
    function: OpenAiToolCallFunction,
}

#[derive(Deserialize)]
struct OpenAiToolCallFunction {
    name: String,
    arguments: String,
}

#[async_trait]
impl LLMPort for OpenAiCompatibleLlm {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
        let system_prompt = Self::build_system_prompt(&request);
        let tools: Vec<OpenAiTool> = request
            .available_tools
            .iter()
            .map(|t| OpenAiTool {
                kind: "function".into(),
                function: OpenAiFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters_schema.clone(),
                },
            })
            .collect();

        let mut messages = vec![ChatMessage {
            role: "system".into(),
            content: Some(system_prompt),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }];

        // M24-2 (journal#466): Durable per-NPC prior conversation history goes chronologically
        // BEFORE the current user turn.
        let push_llm_msg = |messages: &mut Vec<ChatMessage>, msg: &LlmMessage| match msg {
            LlmMessage::System { content } => messages.push(ChatMessage {
                role: "system".into(),
                content: Some(content.clone()),
                tool_calls: None,
                tool_call_id: None,
                name: None,
            }),
            LlmMessage::User { content } => messages.push(ChatMessage {
                role: "user".into(),
                content: Some(content.clone()),
                tool_calls: None,
                tool_call_id: None,
                name: None,
            }),
            LlmMessage::Assistant {
                content,
                tool_calls: assistant_tcs,
            } => {
                let outbound_tcs = if assistant_tcs.is_empty() {
                    None
                } else {
                    Some(
                        assistant_tcs
                            .iter()
                            .map(|tc| OutboundToolCall {
                                id: tc.id.clone(),
                                kind: "function".into(),
                                function: OutboundToolCallFunction {
                                    name: tc.name.clone(),
                                    arguments: tc.arguments.to_string(),
                                },
                            })
                            .collect(),
                    )
                };
                messages.push(ChatMessage {
                    role: "assistant".into(),
                    content: content.clone(),
                    tool_calls: outbound_tcs,
                    tool_call_id: None,
                    name: None,
                });
            }
            LlmMessage::Tool {
                tool_call_id,
                name,
                content,
            } => messages.push(ChatMessage {
                role: "tool".into(),
                content: Some(content.clone()),
                tool_calls: None,
                tool_call_id: Some(tool_call_id.clone()),
                name: Some(name.clone()),
            }),
        };

        for msg in &request.history_messages {
            push_llm_msg(&mut messages, msg);
        }

        messages.push(ChatMessage {
            role: "user".into(),
            content: Some(request.user_message.clone()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        });

        for msg in &request.turn_messages {
            push_llm_msg(&mut messages, msg);
        }

        // PASM State-Based Prompt Augmentation (journal#146, journal#150):
        // append fresh phase-specific instruction right before generation.
        if !request.state_augmentation.trim().is_empty() {
            messages.push(ChatMessage {
                role: "system".into(),
                content: Some(request.state_augmentation.clone()),
                tool_calls: None,
                tool_call_id: None,
                name: None,
            });
        }

        let active_model = self.model.read().unwrap().clone();
        let lower_model = active_model.to_ascii_lowercase();
        // OpenAI GPT-5 & o-series reasoning models reject custom `temperature: 0.7` with HTTP 400.
        let supports_custom_temperature = !(lower_model.starts_with("gpt-5")
            || lower_model.starts_with("o1")
            || lower_model.starts_with("o3")
            || lower_model.starts_with("o4"));
        let reasoning_effort = if lower_model.starts_with("gpt-5.4") && !tools.is_empty() {
            // OpenAI gpt-5.4-* rejects reasoning_effort != "none" when function tools are passed to /v1/chat/completions.
            Some("none".to_string())
        } else if lower_model.starts_with("gpt-5") {
            Some("low".to_string())
        } else {
            None
        };
        let body = ChatCompletionRequest {
            model: active_model,
            messages,
            tools,
            temperature: if supports_custom_temperature {
                Some(0.7)
            } else {
                None
            },
            reasoning_effort,
            user: request.conversation_id.clone(),
        };

        let url = format!("{}/chat/completions", self.base_url);
        let mut req_builder = self.client.post(&url).json(&body);
        if let Some(conv_id) = &request.conversation_id {
            req_builder = req_builder.header("X-Conversation-Id", conv_id);
        }
        if let Some(key) = &self.api_key {
            req_builder = req_builder.bearer_auth(key);
        }

        let resp = req_builder
            .send()
            .await
            .map_err(|e| DomainError::LlmError(format!("{e:?}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::LlmError(format!("HTTP {status}: {text}")));
        }

        let parsed: ChatCompletionResponse = resp
            .json()
            .await
            .map_err(|e| DomainError::LlmError(e.to_string()))?;

        let choice = parsed
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| DomainError::LlmError("empty choices from LLM".into()))?;

        let mut tool_calls = Vec::new();
        for tc in choice.message.tool_calls {
            let args: serde_json::Value =
                serde_json::from_str(&tc.function.arguments).unwrap_or_else(|_| serde_json::json!({}));
            tool_calls.push(ToolCall {
                id: tc.id,
                name: tc.function.name,
                arguments: args,
            });
        }

        let usage = parsed.usage.map(|u| LlmUsage {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
            total_tokens: if u.total_tokens > 0 {
                u.total_tokens
            } else {
                u.prompt_tokens.saturating_add(u.completion_tokens)
            },
        });

        Ok(LlmResponse {
            reply_text: choice.message.content.unwrap_or_default(),
            tool_calls,
            relationship_delta: None,
            new_trait: None,
            usage,
        })
    }

    fn active_model(&self) -> String {
        self.model.read().unwrap().clone()
    }

    fn set_model(&self, model: String) -> DomainResult<String> {
        let trimmed = model.trim().to_string();
        if trimmed.is_empty() {
            return Err(DomainError::LlmError("model name must not be empty".into()));
        }
        *self.model.write().unwrap() = trimmed.clone();
        Ok(trimmed)
    }
}

/// Deterministic offline LLM adapter for tests, headless simulation, and zero-key local demos.
#[derive(Debug, Default, Clone)]
pub struct MockLlmAdapter;

#[async_trait]
impl LLMPort for MockLlmAdapter {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
        // In PASM Step 2 (ActionDecision), MockLlmAdapter already emitted its deterministic
        // tool calls on Step 1, so return NONE with no duplicate tool calls.
        if request.state_augmentation.contains("ACTION_DECISION") {
            return Ok(LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            });
        }

        let lower = request.user_message.to_lowercase();
        let mut tool_calls = Vec::new();

        if (lower.contains("gold") || lower.contains("coin") || lower.contains("золот"))
            && request.available_tools.iter().any(|t| t.name == "give_currency")
        {
            tool_calls.push(ToolCall {
                id: "mock_tc_currency".into(),
                name: "give_currency".into(),
                arguments: serde_json::json!({ "amount": 25 }),
            });
        } else if (lower.contains("follow") || lower.contains("пошли"))
            && request.available_tools.iter().any(|t| t.name == "follow_player")
        {
            tool_calls.push(ToolCall {
                id: "mock_tc_follow".into(),
                name: "follow_player".into(),
                arguments: serde_json::json!({}),
            });
        } else if (lower.contains("letter") || lower.contains("courier") || lower.contains("письм"))
            && request
                .available_tools
                .iter()
                .any(|t| t.name == "send_async_message")
        {
            tool_calls.push(ToolCall {
                id: "mock_tc_msg".into(),
                name: "send_async_message".into(),
                arguments: serde_json::json!({ "subject": "Word from the road", "body": "Meet me in Riverwood." }),
            });
        }

        let known_events: Vec<&str> = request
            .knowledge
            .nodes
            .iter()
            .filter(|n| n.kind == domain::NodeKind::Event)
            .map(|n| n.summary.as_str())
            .collect();

        let reply_text = if known_events.is_empty() {
            format!(
                "{}: Quiet times here in {}. Not much news reaches us.",
                request.npc.name, request.scene.location_id
            )
        } else {
            format!(
                "{}: Aye, I've heard — {}",
                request.npc.name,
                known_events.last().unwrap()
            )
        };

        Ok(LlmResponse {
            reply_text,
            tool_calls,
            relationship_delta: Some(2.0),
            new_trait: None,
            usage: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{NpcProfile, SceneContext, SubgraphView};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn openai_compatible_adapter_parses_reply_and_tool_calls() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "content": "Here, take these septims.",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "give_currency",
                                "arguments": "{\"amount\":100}"
                            }
                        }]
                    }
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let llm = OpenAiCompatibleLlm::new(format!("http://{addr}/v1"), "local-llama", Some("test".into()));
        let req = LlmRequest {
            npc: NpcProfile {
                id: "ralof".into(),
                name: "Ralof".into(),
                race: "Nord".into(),
                gender: "Male".into(),
                current_location: "riverwood".into(),
                factions: vec![],
                traits: vec!["loyal".into()],
                base_lore: "Stormcloak".into(),
                player_relationship: 10.0,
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
                viewed_as_npc: Some("ralof".into()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: None,
                game_time_hours: 10.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "Need some gold".into(),
            system_directives: "Stay in character".into(),
            available_tools: vec![],
            vision_context: None,
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
            history_messages: vec![],
            conversation_id: None,
        };

        let out = llm.generate(req).await.unwrap();
        assert_eq!(out.reply_text, "Here, take these septims.");
        assert_eq!(out.tool_calls.len(), 1);
        assert_eq!(out.tool_calls[0].name, "give_currency");
        assert_eq!(out.tool_calls[0].arguments["amount"], 100);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn openai_compatible_adapter_serializes_turn_messages_and_pasm_augmentation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let n = sock.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let json_body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
            let parsed_req: serde_json::Value = serde_json::from_str(json_body).unwrap();

            let msgs = parsed_req["messages"].as_array().unwrap();
            // system + user + assistant(tool_calls) + tool + trailing PASM system augmentation
            assert_eq!(msgs.len(), 5);
            assert_eq!(msgs[0]["role"], "system");
            assert_eq!(msgs[1]["role"], "user");
            assert_eq!(msgs[2]["role"], "assistant");
            assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_obs_1");
            assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], "perceive_surroundings");
            assert_eq!(msgs[3]["role"], "tool");
            assert_eq!(msgs[3]["tool_call_id"], "call_obs_1");
            assert_eq!(msgs[3]["name"], "perceive_surroundings");
            assert_eq!(msgs[4]["role"], "system");
            assert!(msgs[4]["content"].as_str().unwrap().contains("AWAITING_TOOL_OBSERVATION"));

            let body = serde_json::json!({
                "choices": [{
                    "message": {
                        "content": "I see you holding that blade.",
                        "tool_calls": []
                    }
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let llm = OpenAiCompatibleLlm::new(format!("http://{addr}/v1"), "gpt-4o-mini", Some("test".into()));
        let req = LlmRequest {
            npc: NpcProfile {
                id: "ralof".into(),
                name: "Ralof".into(),
                race: "Nord".into(),
                gender: "Male".into(),
                current_location: "whiterun".into(),
                factions: vec![],
                traits: vec!["loyal".into()],
                base_lore: "Stormcloak".into(),
                player_relationship: 10.0,
                capabilities: vec!["perceive_surroundings".into()],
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
                viewed_as_npc: Some("ralof".into()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: "whiterun".into(),
                weather: None,
                game_time_hours: 10.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "What do you see?".into(),
            system_directives: "Stay in character".into(),
            available_tools: vec![],
            vision_context: None,
            turn_messages: vec![
                LlmMessage::Assistant {
                    content: None,
                    tool_calls: vec![ToolCall {
                        id: "call_obs_1".into(),
                        name: "perceive_surroundings".into(),
                        arguments: serde_json::json!({}),
                    }],
                },
                LlmMessage::Tool {
                    tool_call_id: "call_obs_1".into(),
                    name: "perceive_surroundings".into(),
                    content: "{\"player_weapon_drawn\":true}".into(),
                },
            ],
            state_augmentation: "[PASM PHASE: AWAITING_TOOL_OBSERVATION | turn=1]".into(),
            rendered_system_prompt: None,
            history_messages: vec![],
            conversation_id: None,
        };

        let out = llm.generate(req).await.unwrap();
        assert_eq!(out.reply_text, "I see you holding that blade.");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn openai_compatible_adapter_parses_usage_and_switches_model_live() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(
                req_text.contains("\"model\":\"gpt-4.1-mini\""),
                "expected switched model in request body, got: {req_text}"
            );

            let body = serde_json::json!({
                "choices": [{
                    "message": { "content": "By Ysmir, my blade is ready." }
                }],
                "usage": {
                    "prompt_tokens": 420,
                    "completion_tokens": 35,
                    "total_tokens": 455
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let llm = OpenAiCompatibleLlm::new(format!("http://{addr}/v1"), "gpt-4o-mini", None);
        assert_eq!(llm.active_model(), "gpt-4o-mini");
        assert_eq!(llm.set_model("gpt-4.1-mini".into()).unwrap(), "gpt-4.1-mini");
        assert_eq!(llm.active_model(), "gpt-4.1-mini");

        let req = LlmRequest {
            npc: domain::NpcProfile {
                id: "ralof".into(),
                name: "Ralof".into(),
                race: "Nord".into(),
                gender: "Male".into(),
                current_location: "riverwood".into(),
                factions: vec![],
                traits: vec![],
                base_lore: "Stormcloak".into(),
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
            },
            knowledge: domain::SubgraphView {
                commit_id: "c1".into(),
                viewed_as_npc: Some("ralof".into()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: domain::SceneContext {
                location_id: "riverwood".into(),
                weather: None,
                game_time_hours: 10.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "Ready?".into(),
            system_directives: "Stay in character".into(),
            available_tools: vec![],
            vision_context: None,
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
            history_messages: vec![],
            conversation_id: None,
        };

        let out = llm.generate(req).await.unwrap();
        assert_eq!(out.reply_text, "By Ysmir, my blade is ready.");
        let usage = out.usage.expect("usage should be parsed");
        assert_eq!(usage.prompt_tokens, 420);
        assert_eq!(usage.completion_tokens, 35);
        assert_eq!(usage.total_tokens, 455);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn m25_1_ollama_client_health_list_models_and_chat_roundtrip() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let body = if req_str.starts_with("GET /api/tags") {
                    r#"{"models":[{"name":"qwen2.5:7b","size":4683087332},{"name":"llama3.1:8b","size":4920753328}]}"#
                } else {
                    r#"{"choices":[{"message":{"content":"Привет из локальной Ollama!"}}],"usage":{"prompt_tokens":42,"completion_tokens":12,"total_tokens":54}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let host = format!("http://{addr}");
        let oc = OllamaClient::new(&host);
        assert_eq!(oc.openai_base_url(), format!("http://{addr}/v1"));
        assert!(oc.health_check(None).await);
        let models = oc.list_models().await.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "qwen2.5:7b");

        let llm = OpenAiCompatibleLlm::ollama(&host, "qwen2.5:7b");
        let req = LlmRequest {
            npc: domain::NpcProfile {
                id: "0x0001A66A".into(),
                name: "Amren".into(),
                race: "Redguard".into(),
                gender: "Male".into(),
                current_location: "whiterun".into(),
                factions: vec![],
                traits: vec![],
                base_lore: String::new(),
                player_relationship: 0.0,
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
            },
            knowledge: domain::SubgraphView {
                commit_id: "c1".into(),
                viewed_as_npc: Some("0x0001A66A".into()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: domain::SceneContext {
                location_id: "whiterun".into(),
                weather: None,
                game_time_hours: 12.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "Привет!".into(),
            system_directives: "Stay in character".into(),
            available_tools: vec![],
            vision_context: None,
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
            history_messages: vec![],
            conversation_id: None,
        };
        let out = llm.generate(req).await.unwrap();
        assert_eq!(out.reply_text, "Привет из локальной Ollama!");
        server.await.unwrap();
    }

    #[test]
    fn m40_3_gpt5_nano_request_sets_reasoning_effort_low_and_omits_temperature() {
        let req = ChatCompletionRequest {
            model: "gpt-5-nano".into(),
            messages: vec![],
            tools: vec![],
            temperature: None,
            reasoning_effort: Some("low".into()),
            user: None,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["reasoning_effort"], "low");
        assert!(v.get("temperature").is_none());
    }

    #[tokio::test]
    #[ignore = "hits live OpenAI gpt-5-nano chat/completions using key from .env"]
    async fn live_gpt5_nano_json_contract_smoke_test() {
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

        let llm = OpenAiCompatibleLlm::new("https://api.openai.com/v1", "gpt-5.4-nano", Some(key));
        let req = LlmRequest {
            npc: domain::NpcProfile {
                id: "global_director".into(),
                name: "ConsequenceDirector".into(),
                race: "System".into(),
                gender: "Neutral".into(),
                current_location: "whiterun".into(),
                factions: vec![],
                traits: vec![],
                base_lore: "Skyrim world director".into(),
                player_relationship: 0.0,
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
            },
            knowledge: domain::SubgraphView {
                commit_id: "c1".into(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: domain::SceneContext {
                location_id: "whiterun".into(),
                weather: None,
                game_time_hours: 12.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "Верни строго JSON: {\"title\": \"Короткое название контракта на русском\", \"item\": \"Уникальный артефакт\"}".into(),
            system_directives: "Return ONLY a valid raw JSON object in Russian, no markdown.".into(),
            available_tools: vec![],
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: Some("Return ONLY a valid raw JSON object in Russian, no markdown.".into()),
            conversation_id: None,
        };
        let out = llm.generate(req).await.expect("live gpt-5-nano call should succeed");
        println!("LIVE_GPT5_NANO_JSON: {}", out.reply_text);
        let parsed: serde_json::Value = serde_json::from_str(out.reply_text.trim())
            .expect("gpt-5-nano must return valid JSON");
        assert!(parsed.get("title").and_then(|v| v.as_str()).is_some());
    }
}
