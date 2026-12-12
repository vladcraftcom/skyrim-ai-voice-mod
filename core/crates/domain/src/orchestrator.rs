use crate::error::{DomainError, DomainResult};
use crate::model::{
    AclGrant, AclScope, CommitId, EntityId, GraphDelta, GraphNode, MemorySummary, NodeKind,
    NpcProfile, RelationshipDelta, SceneContext, SubgraphView, WorldEvent,
};
use crate::ports::{
    DebugCallbackPort, KnowledgeGraphPort, LLMPort, LlmRequest, NoopDebugCallback,
    PropagationPolicyPort, TTSPort, ToolDefinition, VisionPort, WorldActionMCPPort,
};
use crate::protocol::{GameCommand, InputMode};
use crate::world_pack::WorldPack;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct PrewarmedContext {
    pub commit_id: CommitId,
    pub npc: NpcProfile,
    pub knowledge: SubgraphView,
    pub eligible_tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnOutcome {
    pub npc_id: EntityId,
    pub reply_text: String,
    pub commands: Vec<GameCommand>,
    pub new_commit_id: CommitId,
    pub used_prewarm: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedInteractAction {
    pub raw_narration: String,
    pub verb_hint: String,
}

pub fn parse_interact_narration(text: &str) -> ParsedInteractAction {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
    let verb_hint = if lower.contains("give") || lower.contains("hand") || lower.contains("place")
        || lower.contains("отда") || lower.contains("клад") || lower.contains("переда")
    {
        "transfer_or_place_item".to_string()
    } else if lower.contains("show") || lower.contains("показ") {
        "show_object".to_string()
    } else if lower.contains("gold") || lower.contains("coin") || lower.contains("золот")
        || lower.contains("денег") || lower.contains("монет")
    {
        "currency_interaction".to_string()
    } else {
        "physical_action".to_string()
    };

    ParsedInteractAction {
        raw_narration: trimmed.to_string(),
        verb_hint,
    }
}

pub struct AgentOrchestrator {
    world_pack: Arc<WorldPack>,
    kg: Arc<dyn KnowledgeGraphPort>,
    propagator: Arc<dyn PropagationPolicyPort>,
    llm: Arc<dyn LLMPort>,
    tts: Arc<dyn TTSPort>,
    mcp: Arc<dyn WorldActionMCPPort>,
    vision: Option<Arc<dyn VisionPort>>,
    debug_cb: Arc<dyn DebugCallbackPort>,
    prewarm_cache: RwLock<HashMap<EntityId, PrewarmedContext>>,
    summarize_every_turns: u32,
    turn_counters: RwLock<HashMap<EntityId, u32>>,
}

impl AgentOrchestrator {
    pub fn new(
        world_pack: Arc<WorldPack>,
        kg: Arc<dyn KnowledgeGraphPort>,
        propagator: Arc<dyn PropagationPolicyPort>,
        llm: Arc<dyn LLMPort>,
        tts: Arc<dyn TTSPort>,
        mcp: Arc<dyn WorldActionMCPPort>,
    ) -> Self {
        Self {
            world_pack,
            kg,
            propagator,
            llm,
            tts,
            mcp,
            vision: None,
            debug_cb: Arc::new(NoopDebugCallback),
            prewarm_cache: RwLock::new(HashMap::new()),
            summarize_every_turns: 4,
            turn_counters: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_vision(mut self, vision: Arc<dyn VisionPort>) -> Self {
        self.vision = Some(vision);
        self
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }

    pub fn with_summarize_every_turns(mut self, turns: u32) -> Self {
        self.summarize_every_turns = turns.max(1);
        self
    }

    /// Pre-fetches the NPC's ACL-filtered KG subgraph and eligible MCP tools while the player is speaking.
    pub async fn prewarm_dialogue(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        scene: &SceneContext,
    ) -> DomainResult<PrewarmedContext> {
        let npc = self
            .kg
            .get_npc(commit_id, npc_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
        let knowledge = self.kg.query_for_npc(commit_id, npc_id).await?;
        let eligible_tools = self.mcp.eligible_tools(&npc, scene);

        let ctx = PrewarmedContext {
            commit_id: commit_id.clone(),
            npc,
            knowledge,
            eligible_tools,
        };

        if let Ok(mut cache) = self.prewarm_cache.write() {
            cache.insert(npc_id.clone(), ctx.clone());
        }

        self.debug_cb
            .emit(
                "pipeline:prewarm_ready",
                serde_json::json!({
                    "commit_id": commit_id,
                    "npc_id": npc_id,
                    "visible_nodes": ctx.knowledge.nodes.len(),
                    "eligible_tools": ctx.eligible_tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
                }),
            )
            .await;

        Ok(ctx)
    }

    /// Advances in-game time and propagates eligible world events across locations & factions.
    pub async fn advance_time_and_propagate(
        &self,
        commit_id: &CommitId,
        new_game_time: f64,
    ) -> DomainResult<(CommitId, Vec<AclGrant>)> {
        let events = self.kg.list_world_events(commit_id).await?;
        let full = self.kg.query_full(commit_id).await?;
        let new_grants = self.propagator.compute_new_grants(
            &self.world_pack,
            &events,
            &full.grants,
            new_game_time,
        );

        if new_grants.is_empty() {
            return Ok((commit_id.clone(), Vec::new()));
        }

        let deltas: Vec<GraphDelta> = new_grants
            .iter()
            .cloned()
            .map(GraphDelta::GrantAcl)
            .collect();

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                new_game_time,
                format!("Rumor propagation ({} new ACL grants)", new_grants.len()),
                None,
                deltas,
            )
            .await?;

        self.debug_cb
            .emit(
                "rumor:propagated",
                serde_json::json!({
                    "commit_id": next_commit,
                    "game_time": new_game_time,
                    "new_grants_count": new_grants.len(),
                    "grants": new_grants,
                }),
            )
            .await;

        Ok((next_commit, new_grants))
    }

    /// Records a new world event and immediately grants visibility to direct witnesses.
    pub async fn record_world_event(
        &self,
        commit_id: &CommitId,
        event: WorldEvent,
    ) -> DomainResult<CommitId> {
        let event_node = GraphNode {
            id: event.id.clone(),
            kind: NodeKind::Event,
            label: event.event_kind.clone(),
            summary: event.summary.clone(),
            game_time: event.game_time,
            metadata: HashMap::from([
                (
                    "location_id".to_string(),
                    serde_json::json!(event.location_id),
                ),
                (
                    "significance".to_string(),
                    serde_json::json!(event.significance),
                ),
            ]),
        };

        let mut deltas = vec![
            GraphDelta::UpsertNode(event_node),
            GraphDelta::RecordWorldEvent(event.clone()),
        ];

        for witness in &event.witnesses {
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: event.id.clone(),
                scope: AclScope::Npc(witness.clone()),
                known_since_game_time: event.game_time,
                certainty: 1.0,
                distortion_note: None,
            }));
        }

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                event.game_time,
                format!("WorldEvent: {} @ {}", event.event_kind, event.location_id),
                None,
                deltas,
            )
            .await?;

        Ok(next_commit)
    }

    /// Processes a player turn (spoken dialogue or freeform physical action narration).
    pub async fn handle_player_input(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        text: &str,
        mode: InputMode,
        scene: &SceneContext,
    ) -> DomainResult<TurnOutcome> {
        // 1. Reuse pre-warmed context if commit_id matches, otherwise fetch live.
        let cached = self
            .prewarm_cache
            .write()
            .ok()
            .and_then(|mut c| c.remove(npc_id))
            .filter(|ctx| &ctx.commit_id == commit_id);

        let (used_prewarm, npc, knowledge, eligible_tools) = match cached {
            Some(ctx) => (true, ctx.npc, ctx.knowledge, ctx.eligible_tools),
            None => {
                let npc = self
                    .kg
                    .get_npc(commit_id, npc_id)
                    .await?
                    .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
                let knowledge = self.kg.query_for_npc(commit_id, npc_id).await?;
                let eligible_tools = self.mcp.eligible_tools(&npc, scene);
                (false, npc, knowledge, eligible_tools)
            }
        };

        // 2. Optional VisionPort description.
        let vision_context = match &self.vision {
            Some(v) => v.capture_scene_description(scene).await?,
            None => None,
        };

        // 3. Build prompt according to input mode (Speech vs Action-Narration Interact).
        let (user_message, mode_directive) = match mode {
            InputMode::Speech => (
                text.to_string(),
                "Respond in-character using ONLY facts present in your knowledge subgraph. Never invent knowledge from distant cities unless it appears in your subgraph.",
            ),
            InputMode::Interact => {
                let parsed = parse_interact_narration(text);
                (
                    format!(
                        "[PLAYER PHYSICAL ACTION ({})]: {}",
                        parsed.verb_hint, parsed.raw_narration
                    ),
                    "The player performed a physical action in front of you. React in-character and call an appropriate world MCP tool if you physically respond.",
                )
            }
        };

        let request = LlmRequest {
            npc: npc.clone(),
            knowledge,
            scene: scene.clone(),
            user_message,
            system_directives: mode_directive.to_string(),
            available_tools: eligible_tools,
            vision_context,
        };

        // 4. Call LLM Port.
        let llm_resp = self.llm.generate(request).await?;

        // 5. Validate & translate MCP world action tool calls into GameCommands.
        let mut commands = Vec::new();
        for call in &llm_resp.tool_calls {
            match self.mcp.validate_and_translate(&npc, scene, call).await {
                Ok(cmd) => {
                    self.debug_cb
                        .emit(
                            "mcp:action_dispatched",
                            serde_json::json!({
                                "npc_id": npc.id,
                                "tool": call.name,
                                "args": call.arguments,
                            }),
                        )
                        .await;
                    commands.push(cmd);
                }
                Err(err) => {
                    tracing::warn!(
                        npc_id = %npc.id,
                        tool = %call.name,
                        error = %err,
                        "MCP action rejected by policy"
                    );
                }
            }
        }

        // 6. Synthesize TTS / text speak command.
        let voice_profile = self.tts.resolve_voice_profile(&npc);
        let tts_res = self
            .tts
            .synthesize(&llm_resp.reply_text, &voice_profile)
            .await?;

        commands.push(GameCommand::NpcSpeak {
            npc_id: npc.id.clone(),
            text: llm_resp.reply_text.clone(),
            audio_path: tts_res.audio_path,
            duration_ms: tts_res.duration_ms,
            voice_profile: Some(tts_res.voice_profile),
        });

        // 7. Record episodic dialogue memory + relationship/personality drift as a DAG commit.
        let mut deltas = Vec::new();
        let turn_id = format!("dlg_{}", Uuid::new_v4());
        let turn_node = GraphNode {
            id: turn_id.clone(),
            kind: NodeKind::Event,
            label: match mode {
                InputMode::Speech => "dialogue_turn".to_string(),
                InputMode::Interact => "interact_turn".to_string(),
            },
            summary: format!("Player: {} | {}: {}", text, npc.name, llm_resp.reply_text),
            game_time: scene.game_time_hours,
            metadata: HashMap::new(),
        };
        deltas.push(GraphDelta::UpsertNode(turn_node));
        deltas.push(GraphDelta::GrantAcl(AclGrant {
            node_id: turn_id,
            scope: AclScope::Npc(npc.id.clone()),
            known_since_game_time: scene.game_time_hours,
            certainty: 1.0,
            distortion_note: None,
        }));

        if let Some(delta) = llm_resp.relationship_delta
            && (delta.abs() > f32::EPSILON || llm_resp.new_trait.is_some())
        {
            deltas.push(GraphDelta::UpdateRelationship(RelationshipDelta {
                npc_id: npc.id.clone(),
                delta,
                add_trait: llm_resp.new_trait.clone(),
                reason: format!("Conversation at t={:.1}h", scene.game_time_hours),
            }));
        }

        // Periodic memory summarization hook.
        let should_summarize = self
            .turn_counters
            .write()
            .ok()
            .map(|mut counters| {
                let entry = counters.entry(npc.id.clone()).or_insert(0);
                *entry += 1;
                *entry % self.summarize_every_turns == 0
            })
            .unwrap_or(false);

        if should_summarize {
            let summary_id = format!("mem_{}", Uuid::new_v4());
            deltas.push(GraphDelta::AddMemorySummary(MemorySummary {
                id: summary_id.clone(),
                npc_id: npc.id.clone(),
                summary: format!(
                    "Condensed recent conversation with player around t={:.1}h: '{}'",
                    scene.game_time_hours, text
                ),
                game_time: scene.game_time_hours,
                turn_count: self.summarize_every_turns,
            }));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: summary_id,
                scope: AclScope::Npc(npc.id.clone()),
                known_since_game_time: scene.game_time_hours,
                certainty: 1.0,
                distortion_note: None,
            }));
        }

        let new_commit_id = self
            .kg
            .append_commit(
                commit_id,
                scene.game_time_hours,
                format!("Dialogue turn with {}", npc.name),
                None,
                deltas,
            )
            .await?;

        Ok(TurnOutcome {
            npc_id: npc.id,
            reply_text: llm_resp.reply_text,
            commands,
            new_commit_id,
            used_prewarm,
        })
    }

    /// Group or radiant NPC-to-NPC conversation without hivemind:
    /// each NPC independently queries ONLY its own ACL subgraph.
    pub async fn handle_group_turn(
        &self,
        commit_id: &CommitId,
        participant_ids: &[EntityId],
        opening_prompt: &str,
        scene: &SceneContext,
    ) -> DomainResult<Vec<TurnOutcome>> {
        let mut outcomes = Vec::new();
        let mut head = commit_id.clone();
        let mut last_line = opening_prompt.to_string();

        for npc_id in participant_ids {
            let outcome = self
                .handle_player_input(&head, npc_id, &last_line, InputMode::Speech, scene)
                .await?;
            head = outcome.new_commit_id.clone();
            last_line = outcome.reply_text.clone();
            outcomes.push(outcome);
        }

        Ok(outcomes)
    }
}
