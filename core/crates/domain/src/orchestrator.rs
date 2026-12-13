use crate::error::{DomainError, DomainResult};
use crate::memory::{
    GatekeeperOutcome, MemoryExtractionInput, MemoryExtractorPort, MemoryGatekeeper,
    RuleBasedMemoryExtractor,
};
use crate::model::{
    AclGrant, AclScope, CommitId, EntityId, GraphDelta, GraphNode, MemorySummary, NodeKind,
    NpcProfile, QuestDelivery, RelationshipDelta, SceneContext, SubgraphView, WorldEvent,
};
use crate::perception::{LivePerceptionStore, NpcLiveAwareness};
use crate::ports::{
    DebugCallbackPort, KnowledgeGraphPort, LLMPort, LlmRequest, NoopDebugCallback,
    PropagationPolicyPort, SimulatedOutcome, SimulationPolicyPort, TTSPort, ToolDefinition,
    VisionPort, WorldActionMCPPort,
};
use crate::protocol::{GameCommand, InputMode};
use crate::simulation::{DefaultWorldSimulationEngine, run_gossip_tick};
use crate::world_pack::WorldPack;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct PrewarmedContext {
    pub commit_id: CommitId,
    pub npc: NpcProfile,
    pub knowledge: SubgraphView,
    pub eligible_tools: Vec<ToolDefinition>,
    pub live_awareness: Option<NpcLiveAwareness>,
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
pub struct BanterOutcome {
    pub new_commit_id: CommitId,
    pub lines: Vec<(EntityId, String)>,
    pub commands: Vec<GameCommand>,
    pub shared_gossip_count: usize,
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
    simulator: Arc<dyn SimulationPolicyPort>,
    memory_extractor: Arc<dyn MemoryExtractorPort>,
    llm: Arc<dyn LLMPort>,
    tts: Arc<dyn TTSPort>,
    mcp: Arc<dyn WorldActionMCPPort>,
    vision: Option<Arc<dyn VisionPort>>,
    debug_cb: Arc<dyn DebugCallbackPort>,
    live_perception: Arc<LivePerceptionStore>,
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
            simulator: Arc::new(DefaultWorldSimulationEngine),
            memory_extractor: Arc::new(RuleBasedMemoryExtractor),
            llm,
            tts,
            mcp,
            vision: None,
            debug_cb: Arc::new(NoopDebugCallback),
            live_perception: Arc::new(LivePerceptionStore::default()),
            prewarm_cache: RwLock::new(HashMap::new()),
            summarize_every_turns: 4,
            turn_counters: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_simulator(mut self, simulator: Arc<dyn SimulationPolicyPort>) -> Self {
        self.simulator = simulator;
        self
    }

    pub fn with_memory_extractor(mut self, extractor: Arc<dyn MemoryExtractorPort>) -> Self {
        self.memory_extractor = extractor;
        self
    }

    pub fn with_vision(mut self, vision: Arc<dyn VisionPort>) -> Self {
        self.vision = Some(vision);
        self
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }

    pub fn with_live_perception(mut self, store: Arc<LivePerceptionStore>) -> Self {
        self.live_perception = store;
        self
    }

    pub fn live_perception(&self) -> Arc<LivePerceptionStore> {
        self.live_perception.clone()
    }

    pub fn with_summarize_every_turns(mut self, turns: u32) -> Self {
        self.summarize_every_turns = turns.max(1);
        self
    }

    /// INV-4 (journal#91): Hard AI gate — rejects any LLM/dialogue/banter call if the player
    /// or the target NPC is dead on `commit_id` (emits `ai:blocked_dead_actor` callback).
    async fn guard_alive_for_ai(
        &self,
        commit_id: &CommitId,
        npc: &NpcProfile,
        operation: &str,
    ) -> DomainResult<()> {
        if self.kg.is_player_dead(commit_id).await? {
            self.debug_cb
                .emit(
                    "ai:blocked_dead_actor",
                    serde_json::json!({
                        "commit_id": commit_id,
                        "reason": "player_dead",
                        "npc_id": npc.id,
                        "operation": operation,
                    }),
                )
                .await;
            return Err(DomainError::ActionRejected(format!(
                "AI call '{operation}' blocked: player is dead on commit {commit_id}"
            )));
        }
        if npc.is_dead {
            self.debug_cb
                .emit(
                    "ai:blocked_dead_actor",
                    serde_json::json!({
                        "commit_id": commit_id,
                        "reason": "npc_dead",
                        "npc_id": npc.id,
                        "npc_name": npc.name,
                        "operation": operation,
                    }),
                )
                .await;
            return Err(DomainError::ActionRejected(format!(
                "AI call '{operation}' blocked: NPC {} ({}) is dead",
                npc.name, npc.id
            )));
        }
        Ok(())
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
        self.guard_alive_for_ai(commit_id, &npc, "prewarm_dialogue")
            .await?;
        let knowledge = self
            .kg
            .query_for_npc(commit_id, npc_id, scene.game_time_hours)
            .await?;
        let eligible_tools = self.mcp.eligible_tools(&npc, scene);

        if let Some(rep) = &knowledge.reputation {
            self.debug_cb
                .emit(
                    "reputation:evaluated",
                    serde_json::json!({
                        "commit_id": commit_id,
                        "npc_id": npc_id,
                        "game_time": scene.game_time_hours,
                        "reputation": rep,
                    }),
                )
                .await;
        }

        let live_awareness = self.live_perception.get_fresh(npc_id);
        let ctx = PrewarmedContext {
            commit_id: commit_id.clone(),
            npc,
            knowledge,
            eligible_tools,
            live_awareness,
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
                (
                    "propagation_radius".to_string(),
                    serde_json::json!(event.propagation_radius),
                ),
                (
                    "reputation_delta".to_string(),
                    serde_json::json!(event.reputation_delta),
                ),
                (
                    "witness_count".to_string(),
                    serde_json::json!(event.witnesses.len()),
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

    /// Runs one tick of offline world simulation ("Offline Life Simulation" / "A-Life 3.0")
    /// on settlements other than `player_location`, persisting WorldEvent + PendingWorldAftermath +
    /// optional DynamicQuest in a single DAG commit (journal#42, journal#43).
    pub async fn run_offline_simulation_tick(
        &self,
        commit_id: &CommitId,
        player_location: &str,
        current_game_time: f64,
        seed: u64,
    ) -> DomainResult<Option<(CommitId, SimulatedOutcome, Vec<GameCommand>)>> {
        let Some(outcome) = self.simulator.simulate_tick(
            &self.world_pack,
            player_location,
            current_game_time,
            seed,
        ) else {
            return Ok(None);
        };

        let ev = &outcome.event;
        let mut deltas = vec![
            GraphDelta::UpsertNode(GraphNode {
                id: ev.id.clone(),
                kind: NodeKind::Event,
                label: ev.event_kind.clone(),
                summary: ev.summary.clone(),
                game_time: ev.game_time,
                metadata: HashMap::from([
                    ("location_id".into(), serde_json::json!(ev.location_id)),
                    ("significance".into(), serde_json::json!(ev.significance)),
                    (
                        "propagation_radius".into(),
                        serde_json::json!(ev.propagation_radius),
                    ),
                    ("simulated".into(), serde_json::json!(true)),
                ]),
            }),
            GraphDelta::RecordWorldEvent(ev.clone()),
            GraphDelta::AddPendingAftermath(outcome.aftermath.clone()),
        ];

        for witness in &ev.witnesses {
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: ev.id.clone(),
                scope: AclScope::Npc(witness.clone()),
                known_since_game_time: ev.game_time,
                certainty: 1.0,
                distortion_note: None,
            }));
        }

        let mut commands = Vec::new();
        if let Some(quest) = &outcome.quest {
            deltas.push(GraphDelta::UpsertQuest(quest.clone()));
            if quest.delivery == QuestDelivery::AnyNpc {
                deltas.push(GraphDelta::GrantAcl(AclGrant {
                    node_id: quest.id.clone(),
                    scope: AclScope::Global,
                    known_since_game_time: quest.created_at_game_time,
                    certainty: 0.85,
                    distortion_note: None,
                }));
            } else {
                commands.push(GameCommand::SpawnCourierNote {
                    request_id: None,
                    quest_id: quest.id.clone(),
                    sender: format!("A Friend near {}", quest.target_location_id),
                    title: quest.title.clone(),
                    body: format!(
                        "{}\n\n{}\n\nObjective: {} (Reward: {} gold)",
                        quest.micro_story, quest.lore_hook, quest.objective, quest.reward_gold
                    ),
                    target_location_id: quest.target_location_id.clone(),
                });
            }
        }

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!("OfflineSim: {} @ {}", ev.event_kind, ev.location_id),
                None,
                deltas,
            )
            .await?;

        self.debug_cb
            .emit(
                "sim:offline_event",
                serde_json::json!({
                    "commit_id": next_commit,
                    "event_id": ev.id,
                    "event_kind": ev.event_kind,
                    "location_id": ev.location_id,
                    "aftermath_id": outcome.aftermath.id,
                }),
            )
            .await;

        if let Some(quest) = &outcome.quest {
            self.debug_cb
                .emit(
                    "quest:generated",
                    serde_json::json!({
                        "commit_id": next_commit,
                        "quest_id": quest.id,
                        "title": quest.title,
                        "delivery": quest.delivery,
                        "target_location_id": quest.target_location_id,
                    }),
                )
                .await;
        }

        Ok(Some((next_commit, outcome, commands)))
    }

    /// Handles `GameEvent::LocationEntered`: materializes any pending, non-expired
    /// `PendingWorldAftermath` for `location_id` exactly once (idempotent on re-entry).
    pub async fn handle_location_entered(
        &self,
        commit_id: &CommitId,
        location_id: &EntityId,
        current_game_time: f64,
    ) -> DomainResult<(CommitId, Vec<GameCommand>)> {
        let pending = self.kg.list_pending_aftermath(commit_id).await?;
        let due: Vec<_> = pending
            .into_iter()
            .filter(|a| {
                !a.materialized
                    && &a.location_id == location_id
                    && current_game_time <= a.expires_at_game_time
            })
            .collect();

        if due.is_empty() {
            return Ok((commit_id.clone(), Vec::new()));
        }

        let mut commands = Vec::new();
        let mut deltas = Vec::new();
        let mut materialized_ids = Vec::new();

        for aft in due {
            materialized_ids.push(aft.id.clone());
            deltas.push(GraphDelta::MarkAftermathMaterialized {
                aftermath_id: aft.id.clone(),
                game_time: current_game_time,
            });
            commands.push(GameCommand::MaterializeAftermath {
                aftermath_id: aft.id,
                location_id: aft.location_id,
                template: aft.template,
                description: aft.description,
                spawn_specs: aft.spawn_specs,
            });
        }

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!(
                    "Materialized {} aftermath(s) @ {}",
                    materialized_ids.len(),
                    location_id
                ),
                None,
                deltas,
            )
            .await?;

        self.debug_cb
            .emit(
                "aftermath:materialized",
                serde_json::json!({
                    "commit_id": next_commit,
                    "location_id": location_id,
                    "aftermath_ids": materialized_ids,
                }),
            )
            .await;

        Ok((next_commit, commands))
    }

    /// Runs the P-4 Tier 2 Scribe (`MemoryExtractorPort` + `MemoryGatekeeper`) asynchronously
    /// after a dialogue turn and commits validated `PersonalFact`, `RelationshipShift`, and
    /// `GossipCandidate` deltas with a hard ACL ceiling (`Npc(speaker) + physical_witnesses`).
    pub async fn run_memory_scribe(
        &self,
        commit_id: &CommitId,
        input: &MemoryExtractionInput,
    ) -> DomainResult<(CommitId, GatekeeperOutcome)> {
        let proposals = self.memory_extractor.extract(input).await?;
        let view = self
            .kg
            .query_for_npc(commit_id, &input.npc_id, input.game_time)
            .await?;
        let existing_summaries: HashSet<String> = view
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::PersonalFact | NodeKind::Gossip))
            .map(|n| n.summary.clone())
            .collect();

        let outcome = MemoryGatekeeper::validate_and_emit(
            &input.npc_id,
            &input.scene.nearby_npcs,
            input.game_time,
            &proposals,
            &existing_summaries,
            self.debug_cb.as_ref(),
        )
        .await;

        if outcome.deltas.is_empty() {
            return Ok((commit_id.clone(), outcome));
        }

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                input.game_time,
                format!(
                    "MemoryScribe ({} proposals -> {} deltas for {})",
                    outcome.accepted_proposals,
                    outcome.deltas.len(),
                    input.npc_name
                ),
                None,
                outcome.deltas.clone(),
            )
            .await?;

        Ok((next_commit, outcome))
    }

    /// Runs a Zero-LLM Offline Social Gossip Tick over `social_links` (journal#66).
    pub async fn run_social_gossip_tick(
        &self,
        commit_id: &CommitId,
        current_game_time: f64,
    ) -> DomainResult<(CommitId, Vec<AclGrant>)> {
        let full = self.kg.query_full(commit_id).await?;
        let grants = run_gossip_tick(&self.world_pack, &full, current_game_time);
        if grants.is_empty() {
            return Ok((commit_id.clone(), Vec::new()));
        }

        let deltas: Vec<GraphDelta> = grants.iter().cloned().map(GraphDelta::GrantAcl).collect();
        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!("Offline social gossip spread ({} grants)", grants.len()),
                None,
                deltas,
            )
            .await?;

        self.debug_cb
            .emit(
                "gossip:offline_spread",
                serde_json::json!({
                    "commit_id": next_commit,
                    "game_time": current_game_time,
                    "grants_count": grants.len(),
                    "grants": grants,
                }),
            )
            .await;

        Ok((next_commit, grants))
    }

    /// Runs a 2-turn Online Radiant NPC-to-NPC Banter exchange (journal#66, journal#9):
    /// - If `npc_a` trusts `npc_b` (social_link or shared faction), injects `npc_a`'s shareable
    ///   gossip into `npc_a`'s prompt and transfers it to `npc_b` + physical `witnesses` with
    ///   decayed certainty (`* 0.85`).
    /// - Runs `MemoryExtractorPort` + `MemoryGatekeeper` on the exchange (zero hivemind).
    pub async fn handle_radiant_banter(
        &self,
        commit_id: &CommitId,
        npc_a_id: &EntityId,
        npc_b_id: &EntityId,
        location_id: &EntityId,
        witnesses: &[EntityId],
        current_game_time: f64,
    ) -> DomainResult<BanterOutcome> {
        let npc_a = self
            .kg
            .get_npc(commit_id, npc_a_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(npc_a_id.clone()))?;
        let npc_b = self
            .kg
            .get_npc(commit_id, npc_b_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(npc_b_id.clone()))?;
        self.guard_alive_for_ai(commit_id, &npc_a, "radiant_banter")
            .await?;
        self.guard_alive_for_ai(commit_id, &npc_b, "radiant_banter")
            .await?;

        let view_a = self
            .kg
            .query_for_npc(commit_id, npc_a_id, current_game_time)
            .await?;
        let view_b = self
            .kg
            .query_for_npc(commit_id, npc_b_id, current_game_time)
            .await?;

        let trusts = npcs_trust_each_other(&npc_a, &npc_b);
        let b_known_ids: HashSet<&str> = view_b.nodes.iter().map(|n| n.id.as_str()).collect();
        let shareable_gossip: Vec<(&GraphNode, f32)> = if trusts {
            view_a
                .nodes
                .iter()
                .filter(|n| {
                    n.kind == NodeKind::Gossip
                        && n.metadata.get("willing_to_share") == Some(&serde_json::json!(true))
                        && !b_known_ids.contains(n.id.as_str())
                })
                .map(|n| {
                    let cert = view_a
                        .grants
                        .iter()
                        .filter(|g| g.node_id == n.id)
                        .map(|g| g.certainty)
                        .fold(1.0f32, f32::min);
                    (n, cert)
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut nearby = witnesses.to_vec();
        if !nearby.contains(npc_a_id) {
            nearby.push(npc_a_id.clone());
        }
        if !nearby.contains(npc_b_id) {
            nearby.push(npc_b_id.clone());
        }

        let scene = SceneContext {
            location_id: location_id.clone(),
            weather: None,
            game_time_hours: current_game_time,
            player_activity: None,
            npc_activity: Some("radiant_banter".into()),
            nearby_npcs: nearby.clone(),
            nearby_items: vec![],
        };

        let gossip_prompt = if shareable_gossip.is_empty() {
            format!("Greet {} casually in {}.", npc_b.name, location_id)
        } else {
            let summaries: Vec<&str> = shareable_gossip
                .iter()
                .map(|(n, _)| n.summary.as_str())
                .collect();
            format!(
                "Share this news with {}: {}",
                npc_b.name,
                summaries.join(" | ")
            )
        };

        // Turn 1: NPC A speaks to NPC B
        let resp_a = self
            .llm
            .generate(LlmRequest {
                npc: npc_a.clone(),
                knowledge: view_a.clone(),
                scene: scene.clone(),
                user_message: gossip_prompt,
                system_directives: format!(
                    "Short 1-2 sentence radiant banter with {} in {}.",
                    npc_b.name, location_id
                ),
                available_tools: vec![],
                vision_context: None,
            })
            .await?;

        // Turn 2: NPC B replies to NPC A
        let resp_b = self
            .llm
            .generate(LlmRequest {
                npc: npc_b.clone(),
                knowledge: view_b.clone(),
                scene: scene.clone(),
                user_message: format!("{} says: \"{}\"", npc_a.name, resp_a.reply_text),
                system_directives: format!(
                    "Short 1-2 sentence radiant banter reply to {} in {}.",
                    npc_a.name, location_id
                ),
                available_tools: vec![],
                vision_context: None,
            })
            .await?;

        let mut deltas = Vec::new();

        // Transfer shared gossip nodes to NPC B + physical witnesses within 10m with decayed certainty.
        let mut recipients: HashSet<EntityId> = HashSet::new();
        recipients.insert(npc_b_id.clone());
        for w in witnesses {
            if w != npc_a_id {
                recipients.insert(w.clone());
            }
        }
        let shared_gossip_count = shareable_gossip.len();
        for (gossip_node, src_cert) in &shareable_gossip {
            let decayed = (src_cert * 0.85).clamp(0.1, 1.0);
            for recip in &recipients {
                deltas.push(GraphDelta::GrantAcl(AclGrant {
                    node_id: gossip_node.id.clone(),
                    scope: AclScope::Npc(recip.clone()),
                    known_since_game_time: current_game_time,
                    certainty: decayed,
                    distortion_note: Some(format!(
                        "Overheard in radiant banter from {} in {}",
                        npc_a.name, location_id
                    )),
                }));
            }
        }

        // Run P-4 Scribe + Gatekeeper on NPC B's perception of the exchange.
        let scribe_input = MemoryExtractionInput {
            npc_id: npc_b_id.clone(),
            npc_name: npc_b.name.clone(),
            speaker_text: resp_a.reply_text.clone(),
            npc_reply: resp_b.reply_text.clone(),
            scene: scene.clone(),
            game_time: current_game_time,
        };
        let proposals = self.memory_extractor.extract(&scribe_input).await?;
        let existing_b: HashSet<String> = view_b
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::PersonalFact | NodeKind::Gossip))
            .map(|n| n.summary.clone())
            .collect();
        let gk = MemoryGatekeeper::validate_and_emit(
            npc_b_id,
            &nearby,
            current_game_time,
            &proposals,
            &existing_b,
            self.debug_cb.as_ref(),
        )
        .await;
        deltas.extend(gk.deltas);

        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!("Radiant banter: {} <-> {} @ {}", npc_a.name, npc_b.name, location_id),
                None,
                deltas,
            )
            .await?;

        self.debug_cb
            .emit(
                "banter:completed",
                serde_json::json!({
                    "commit_id": next_commit,
                    "npc_a": npc_a_id,
                    "npc_b": npc_b_id,
                    "location_id": location_id,
                    "shared_gossip_count": shared_gossip_count,
                    "witnesses": witnesses,
                }),
            )
            .await;

        let prof_a = self.tts.resolve_voice_profile(&npc_a);
        let prof_b = self.tts.resolve_voice_profile(&npc_b);
        let tts_a = self.tts.synthesize(&resp_a.reply_text, &prof_a).await?;
        let tts_b = self.tts.synthesize(&resp_b.reply_text, &prof_b).await?;

        let commands = vec![
            GameCommand::NpcSpeak {
                npc_id: npc_a_id.clone(),
                text: resp_a.reply_text.clone(),
                audio_path: tts_a.audio_path,
                duration_ms: tts_a.duration_ms,
                voice_profile: Some(tts_a.voice_profile),
            },
            GameCommand::NpcSpeak {
                npc_id: npc_b_id.clone(),
                text: resp_b.reply_text.clone(),
                audio_path: tts_b.audio_path,
                duration_ms: tts_b.duration_ms,
                voice_profile: Some(tts_b.voice_profile),
            },
        ];

        Ok(BanterOutcome {
            new_commit_id: next_commit,
            lines: vec![
                (npc_a_id.clone(), resp_a.reply_text),
                (npc_b_id.clone(), resp_b.reply_text),
            ],
            commands,
            shared_gossip_count,
        })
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
            Some(ctx) => {
                self.guard_alive_for_ai(commit_id, &ctx.npc, "player_input")
                    .await?;
                (true, ctx.npc, ctx.knowledge, ctx.eligible_tools)
            }
            None => {
                let npc = self
                    .kg
                    .get_npc(commit_id, npc_id)
                    .await?
                    .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
                self.guard_alive_for_ai(commit_id, &npc, "player_input")
                    .await?;
                let knowledge = self
                    .kg
                    .query_for_npc(commit_id, npc_id, scene.game_time_hours)
                    .await?;
                if let Some(rep) = &knowledge.reputation {
                    self.debug_cb
                        .emit(
                            "reputation:evaluated",
                            serde_json::json!({
                                "commit_id": commit_id,
                                "npc_id": npc_id,
                                "game_time": scene.game_time_hours,
                                "reputation": rep,
                            }),
                        )
                        .await;
                }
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

        // Note (P-5 / journal#98): Live sensory awareness is intentionally NOT force-injected
        // into `system_directives` yet; it is stored in `LivePerceptionStore` and attached to
        // `PrewarmedContext` while the AI consumption pattern (on-demand MCP tool vs. selective
        // trigger vs. prompt block) is finalized with the user.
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

fn npcs_trust_each_other(a: &NpcProfile, b: &NpcProfile) -> bool {
    if a.social_links.iter().any(|(id, _)| id == &b.id)
        || b.social_links.iter().any(|(id, _)| id == &a.id)
    {
        return true;
    }
    a.factions.iter().any(|f| b.factions.contains(f))
}
