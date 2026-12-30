use crate::error::{DomainError, DomainResult};
use crate::ports::{DebugCallbackPort, LLMPort, LlmMessage, LlmRequest};
use serde::de::DeserializeOwned;

/// Typed communication contract for any structured JSON LLM response boundary (M24-2, journal#465).
///
/// Every structured LLM node (Memory Scribe, Worldview Synthesis, Consequence Director,
/// Quest DAG Authoring, etc.) implements `ContractSpec` so `execute_with_contract` can:
/// 1. Inject the contract schema just-in-time via PASM `state_augmentation`.
/// 2. Validate both serde deserialization AND domain semantic invariants (`validate`).
/// 3. Automatically run a bounded self-healing PASM contract-repair loop on violations.
pub trait ContractSpec: DeserializeOwned {
    /// Short machine-readable contract identifier (e.g. `"memory_scribe"`, `"worldview_opinion"`).
    fn contract_name() -> &'static str;

    /// Concise schema specification injected JIT into PASM augmentation and repair turns.
    fn schema_description() -> &'static str;

    /// Concrete valid JSON example shown on repair turns so the LLM self-corrects reliably.
    fn json_example() -> &'static str;

    /// Domain-level semantic validation after serde deserialization succeeds.
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Successful outcome of `execute_with_contract`.
#[derive(Debug, Clone)]
pub struct ContractExecutionResult<T> {
    pub value: T,
    /// Total attempts executed (`1` = succeeded on first try, `2+` = repaired).
    pub attempts: usize,
    /// True if at least one PASM contract-repair turn was required.
    pub repaired: bool,
    /// Raw final assistant text that passed contract validation.
    pub raw_reply: String,
}

/// Strips optional markdown code fences (` ```json ... ``` ` or ` ``` ... ``` `) around JSON.
pub fn strip_markdown_json_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```json") {
        rest.trim_end_matches("```").trim()
    } else if let Some(rest) = trimmed.strip_prefix("```JSON") {
        rest.trim_end_matches("```").trim()
    } else if let Some(rest) = trimmed.strip_prefix("```") {
        rest.trim_end_matches("```").trim()
    } else {
        trimmed
    }
}

/// Executes a structured LLM call with mandatory Rust typed contract enforcement and a bounded
/// self-healing PASM repair loop (M24-2, journal#465).
///
/// - `max_retries`: number of repair retries after the initial attempt (e.g. `2` => up to 3 total calls).
/// - Emits `pasm:contract_violation` on every parse/validation failure.
/// - Emits `pasm:contract_repaired` when a subsequent retry succeeds.
pub async fn execute_with_contract<T: ContractSpec>(
    llm: &dyn LLMPort,
    mut request: LlmRequest,
    max_retries: usize,
    debug_cb: Option<&dyn DebugCallbackPort>,
) -> DomainResult<ContractExecutionResult<T>> {
    let contract = T::contract_name();
    let total_attempts = max_retries.saturating_add(1);

    // Inject compact JIT PASM contract instruction if not already present.
    let initial_contract_aug = format!(
        "[PASM CONTRACT: {}] Respond ONLY with valid compact JSON matching this exact schema (no markdown fences, no commentary): {}",
        contract,
        T::schema_description()
    );
    if request.state_augmentation.trim().is_empty() {
        request.state_augmentation = initial_contract_aug;
    } else if !request.state_augmentation.contains("[PASM CONTRACT:") {
        request.state_augmentation.push('\n');
        request.state_augmentation.push_str(&initial_contract_aug);
    }

    let mut last_error = String::new();

    for attempt in 1..=total_attempts {
        let resp = llm.generate(request.clone()).await?;
        let raw_reply = resp.reply_text;
        let cleaned = strip_markdown_json_fences(&raw_reply);

        let parse_res: Result<T, String> = match serde_json::from_str::<T>(cleaned) {
            Ok(val) => match val.validate() {
                Ok(()) => Ok(val),
                Err(sem_err) => Err(format!("semantic validation error: {sem_err}")),
            },
            Err(serde_err) => Err(format!("JSON deserialize error: {serde_err}")),
        };

        match parse_res {
            Ok(value) => {
                let repaired = attempt > 1;
                if repaired
                    && let Some(cb) = debug_cb
                {
                    cb.emit(
                        "pasm:contract_repaired",
                        serde_json::json!({
                            "contract": contract,
                            "attempts": attempt,
                            "npc_id": request.npc.id,
                            "conversation_id": request.conversation_id,
                        }),
                    )
                    .await;
                }
                return Ok(ContractExecutionResult {
                    value,
                    attempts: attempt,
                    repaired,
                    raw_reply,
                });
            }
            Err(err_msg) => {
                last_error = err_msg.clone();
                let preview: String = raw_reply.chars().take(200).collect();
                if let Some(cb) = debug_cb {
                    cb.emit(
                        "pasm:contract_violation",
                        serde_json::json!({
                            "contract": contract,
                            "attempt": attempt,
                            "max_retries": max_retries,
                            "error": err_msg,
                            "raw_preview": preview,
                            "npc_id": request.npc.id,
                            "conversation_id": request.conversation_id,
                        }),
                    )
                    .await;
                }

                if attempt < total_attempts {
                    // Append invalid assistant output + explicit PASM repair turn with exact error + valid example.
                    request.turn_messages.push(LlmMessage::Assistant {
                        content: Some(raw_reply),
                        tool_calls: vec![],
                    });
                    request.turn_messages.push(LlmMessage::User {
                        content: format!(
                            "CONTRACT VIOLATION on '{contract}' (attempt {attempt}/{total_attempts}): {err_msg}\n\
                             Required schema: {}\n\
                             Valid JSON example:\n{}\n\
                             Re-emit your answer as strictly valid JSON matching the schema above. Output ONLY the JSON object.",
                            T::schema_description(),
                            T::json_example()
                        ),
                    });
                    request.state_augmentation = format!(
                        "[PASM PHASE: CONTRACT_REPAIR | contract={contract} | attempt={}] Fix the exact contract error reported above and output ONLY valid JSON with no markdown fences or extra prose.",
                        attempt + 1
                    );
                }
            }
        }
    }

    Err(DomainError::LlmError(format!(
        "PASM contract '{contract}' failed after {total_attempts} attempt(s): {last_error}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{NpcProfile, SceneContext, SubgraphView};
    use crate::ports::{LlmResponse, NoopDebugCallback};
    use async_trait::async_trait;
    use serde::Deserialize;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct TestContractOutput {
        title: String,
        score: i32,
    }

    impl ContractSpec for TestContractOutput {
        fn contract_name() -> &'static str {
            "test_contract"
        }

        fn schema_description() -> &'static str {
            r#"{"title":"<non-empty string>","score":<integer 1..=100>}"#
        }

        fn json_example() -> &'static str {
            r#"{"title":"Whiterun Watch","score":75}"#
        }

        fn validate(&self) -> Result<(), String> {
            if self.title.trim().is_empty() {
                return Err("title must not be empty".into());
            }
            if !(1..=100).contains(&self.score) {
                return Err(format!("score {} out of range 1..=100", self.score));
            }
            Ok(())
        }
    }

    struct ScriptedLlm {
        replies: Mutex<Vec<String>>,
        seen_requests: Mutex<Vec<LlmRequest>>,
    }

    impl ScriptedLlm {
        fn new(replies: Vec<&str>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().rev().map(str::to_string).collect()),
                seen_requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl LLMPort for ScriptedLlm {
        async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
            self.seen_requests.lock().unwrap().push(request);
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop()
                .unwrap_or_else(|| "{}".into());
            Ok(LlmResponse {
                reply_text: reply,
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            })
        }
    }

    struct RecordingCallback {
        events: Mutex<Vec<(String, serde_json::Value)>>,
    }

    #[async_trait]
    impl DebugCallbackPort for RecordingCallback {
        async fn emit(&self, event_name: &str, payload: serde_json::Value) {
            self.events
                .lock()
                .unwrap()
                .push((event_name.to_string(), payload));
        }
    }

    fn dummy_request() -> LlmRequest {
        LlmRequest {
            npc: NpcProfile {
                id: "test_agent".into(),
                name: "Test Agent".into(),
                race: "System".into(),
                gender: "Unknown".into(),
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
            knowledge: SubgraphView {
                commit_id: String::new(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: "whiterun".into(),
                game_time_hours: 10.0,
                weather: None,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            user_message: "Generate test payload.".into(),
            system_directives: "Return JSON.".into(),
            available_tools: vec![],
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: Some("You are a test system agent.".into()),
            conversation_id: Some("conv_test_01".into()),
        }
    }

    #[tokio::test]
    async fn m24_2_contract_succeeds_first_try_and_strips_fences() {
        let llm = ScriptedLlm::new(vec!["```json\n{\"title\":\"Dragonsreach\",\"score\":90}\n```"]);
        let cb = NoopDebugCallback;
        let res = execute_with_contract::<TestContractOutput>(&llm, dummy_request(), 2, Some(&cb))
            .await
            .unwrap();
        assert_eq!(res.attempts, 1);
        assert!(!res.repaired);
        assert_eq!(res.value.title, "Dragonsreach");
        assert_eq!(res.value.score, 90);
    }

    #[tokio::test]
    async fn m24_2_contract_repairs_broken_json_and_emits_callbacks() {
        let llm = ScriptedLlm::new(vec![
            "Here is my answer: {broken json",
            r#"{"title":"Breezehome","score":88}"#,
        ]);
        let cb = Arc::new(RecordingCallback {
            events: Mutex::new(Vec::new()),
        });
        let res = execute_with_contract::<TestContractOutput>(
            &llm,
            dummy_request(),
            2,
            Some(cb.as_ref()),
        )
        .await
        .unwrap();

        assert_eq!(res.attempts, 2);
        assert!(res.repaired);
        assert_eq!(res.value.title, "Breezehome");

        // Verify repair turn carried exact error + valid JSON example.
        let reqs = llm.seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1].state_augmentation.contains("CONTRACT_REPAIR"));
        let repair_text = match reqs[1].turn_messages.last().unwrap() {
            LlmMessage::User { content } => content.clone(),
            _ => panic!("expected repair user message"),
        };
        assert!(repair_text.contains("CONTRACT VIOLATION"));
        assert!(repair_text.contains("Whiterun Watch"));

        // Verify callbacks emitted in order: violation -> repaired.
        let events = cb.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "pasm:contract_violation");
        assert_eq!(events[1].0, "pasm:contract_repaired");
    }

    #[tokio::test]
    async fn m24_2_contract_exhausts_retries_on_semantic_violation() {
        let llm = ScriptedLlm::new(vec![
            r#"{"title":"Bad","score":999}"#,
            r#"{"title":"","score":50}"#,
            r#"not json at all"#,
        ]);
        let cb = Arc::new(RecordingCallback {
            events: Mutex::new(Vec::new()),
        });
        let err = execute_with_contract::<TestContractOutput>(
            &llm,
            dummy_request(),
            2,
            Some(cb.as_ref()),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("failed after 3 attempt(s)"));
        let events = cb.events.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|(name, _)| name == "pasm:contract_violation"));
    }
}
