use async_trait::async_trait;
use domain::{DomainError, DomainResult, LLMPort, LlmRequest, LlmResponse, ToolCall};
use serde::{Deserialize, Serialize};

/// OpenAI-compatible HTTP adapter (works with local llama.cpp server, Ollama, LM Studio, OpenRouter, OpenAI).
pub struct OpenAiCompatibleLlm {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl OpenAiCompatibleLlm {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
        }
    }

    fn build_system_prompt(req: &LlmRequest) -> String {
        let facts: Vec<String> = req
            .knowledge
            .nodes
            .iter()
            .map(|n| format!("- [{}] {}: {}", format!("{:?}", n.kind).to_lowercase(), n.label, n.summary))
            .collect();

        format!(
            "You are {name} ({race} {gender}).\nLocation: {loc}\nTraits: {traits}\nRelationship with player: {rel:.1}/100\nBase Lore: {lore}\n\nYour known world facts (STRICT ACL — do not mention anything outside this list):\n{facts}\n\nDirectives: {dir}",
            name = req.npc.name,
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
    temperature: f32,
}

#[derive(Serialize)]
struct ChatMessage {
    role: String,
    content: String,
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
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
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

        let body = ChatCompletionRequest {
            model: self.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".into(),
                    content: system_prompt,
                },
                ChatMessage {
                    role: "user".into(),
                    content: request.user_message.clone(),
                },
            ],
            tools,
            temperature: 0.7,
        };

        let url = format!("{}/chat/completions", self.base_url);
        let mut req_builder = self.client.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            req_builder = req_builder.bearer_auth(key);
        }

        let resp = req_builder
            .send()
            .await
            .map_err(|e| DomainError::LlmError(e.to_string()))?;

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

        Ok(LlmResponse {
            reply_text: choice.message.content.unwrap_or_default(),
            tool_calls,
            relationship_delta: None,
            new_trait: None,
        })
    }
}

/// Deterministic offline LLM adapter for tests, headless simulation, and zero-key local demos.
#[derive(Debug, Default, Clone)]
pub struct MockLlmAdapter;

#[async_trait]
impl LLMPort for MockLlmAdapter {
    async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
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
        };

        let out = llm.generate(req).await.unwrap();
        assert_eq!(out.reply_text, "Here, take these septims.");
        assert_eq!(out.tool_calls.len(), 1);
        assert_eq!(out.tool_calls[0].name, "give_currency");
        assert_eq!(out.tool_calls[0].arguments["amount"], 100);
        server.await.unwrap();
    }
}
