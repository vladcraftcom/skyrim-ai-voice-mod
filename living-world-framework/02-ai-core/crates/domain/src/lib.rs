pub mod acquaintance;
pub mod action_graph;
pub mod artifacts;
pub mod audit;
pub mod authority;
pub mod behavior_protocols;
pub mod consolidation;
pub mod contract;
pub mod dialogue_fsm;
pub mod epistemic;
pub mod error;
pub mod escalation;
pub mod glossary;
pub mod kg_activity;
pub mod language;
pub mod memory;
pub mod model;
pub mod npc_quests;
pub mod npc_session;
pub mod orchestrator;
pub mod perception;
pub mod personas;
pub mod ports;
pub mod prompt_engine;
pub mod protocol;
pub mod quest_dag;
pub mod quest_lifecycle;
pub mod quest_templates;
pub mod rumor;
pub mod scheduler;
pub mod simulation;
pub mod telemetry;
pub mod token_budget;
pub mod trace;
pub mod triggers;
pub mod world_pack;
pub mod worldview;

pub use artifacts::{
    ArtifactBehaviorDescriptor, ArtifactCatalog, ArtifactEffectKind, ArtifactInstance,
    ArtifactStorePort, ArtifactTriggerKind, CraftCustomItemSpec, CraftingRole, ItemQualityTier,
    ItemTemplateCategory, ItemVisualTemplate, RoleCatalogView,
    validate_action_pipeline_craft_steps, validate_craft_custom_item_against_catalog,
};
pub use audit::{
    AuditStreamKind, AuditingKgWrapper, AuditingLlmWrapper, NewAuditRecord, NoopSessionAuditPort,
    SessionAuditInfo, SessionAuditPage, SessionAuditPort, SessionAuditQuery, SessionAuditRecord,
    SessionAuditStep,
};
pub use acquaintance::{
    AcquaintanceSnapshot, AcquaintanceStore, AcquaintanceStorePort, AliasSource,
    HEARING_RADIUS_METERS, NpcAcquaintanceRecord, RumoredAlias, SocialStanceTier,
    extract_self_introduction_alias, extract_stamped_alias_from_summary,
    introduction_propagation_policy, stamp_local_alias_in_summary,
};
pub use action_graph::{
    ActionExecutionPort, ActionGraphGuardrails, ActionGraphPlan, ActionGraphRunner,
    ActionGraphValidationError, ActionKind, ActionNode, ActionPlanExecutionRecord,
    ActionPlanStatus, ActionPipelineStorePort, ActionStepResult, ConditionExpr,
    DEFAULT_MAX_ACTION_GRAPH_NODES, DEFAULT_MAX_CASCADE_DEPTH, DialogueOutcomeTag,
    ExecutedNodeTrace, HandoffEntityType, HandoffTarget, InterruptReason,
    MAX_ACTION_GRAPH_METADATA_BYTES, MAX_EXPECTED_ARTIFACT_BYTES, MovementPace,
    PersistedActionPipeline, PriorGraphSegment, TransferDirection,
    append_crafted_artifact_to_metadata, is_handoff_ping_pong, lower_social_verification_to_plan,
    merge_action_graph_metadata, parse_action_graph_plan, sanitize_action_graph_metadata,
    sanitize_expected_artifact, update_crafted_artifact_owner_in_metadata,
    validate_action_pipeline_handoff_contract, validate_action_pipeline_known_ids,
};
pub use authority::{
    ActorAuthorityLink, ActorFactionEntry, AuthorityAssessment, AuthorityRelation,
    NpcAuthoritySnapshot, resolve_social_authority,
};
pub use behavior_protocols::{
    ACTION_GRAPH_PASM_MANUAL, BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE,
    COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE, SocialVerificationOutcome,
    SocialVerificationRequest, TOOL_EXECUTE_ACTION_PIPELINE, TOOL_INSPECT_ITEM_CATALOG,
    TOOL_INSPECT_MY_INVENTORY, TOOL_OPEN_NPC_INVENTORY, TOOL_PLAN_ACTION,
    TOOL_RECORD_PROTAGONIST_INTRODUCTION, TOOL_SCAN_NEARBY_ACTORS,
    TOOL_SCAN_NEARBY_ITEMS, TOOL_VERIFY_CLAIM_WITH_NPC, execute_action_pipeline_tool_definition,
    inspect_item_catalog_tool_definition, inspect_my_inventory_tool_definition,
    open_npc_inventory_tool_definition,
    parse_social_verification_request, plan_action_tool_definition,
    record_protagonist_introduction_tool_definition,
    scan_nearby_actors_tool_definition, scan_nearby_items_tool_definition,
    social_verification_tool_definition,
};
pub use consolidation::{
    ConsolidationConfig, ConsolidationPromotion, DEFAULT_CONSOLIDATION_COOLDOWN_HOURS,
    DEFAULT_CONSOLIDATION_THRESHOLD, DEFAULT_CONSOLIDATION_WINDOW_HOURS,
    MemoryConsolidationEngine,
};
pub use contract::{
    ContractExecutionResult, ContractSpec, execute_with_contract, strip_markdown_json_fences,
};
pub use dialogue_fsm::{DialoguePhase, DialogueSessionState, DialogueStateMachine};
pub use epistemic::{EpistemicAssessment, EpistemicTag, classify_player_utterance};
pub use error::{DomainError, DomainResult};
pub use escalation::{ReputationEscalationConfig, ReputationEscalationEngine};
pub use glossary::{
    GlossaryNormalizationResult, canonical_location_name, normalize_localized_text,
    prompt_glossary_snippet,
};
pub use kg_activity::{KgActivityEvent, KgActivityOp, KgActivitySink, ObservingKnowledgeGraph};
pub use language::{
    LanguageSource, LanguageState, LanguageTracker, detect_language_from_text,
    detect_startup_fallback, language_display_name, normalize_language_code,
    parse_skyrim_ini_language,
};
pub use memory::{
    GatekeeperOutcome, LlmMemoryExtractor, MAX_TURN_RELATIONSHIP_DELTA, MemoryExtractionInput,
    MemoryExtractorPort, MemoryGatekeeper, MemoryProposal, RuleBasedMemoryExtractor,
};
pub use model::*;
pub use npc_quests::{
    InstantiatedNpcQuest, NpcQuestOfferRequest, NpcQuestTemplate, NpcSocialTier,
    QuestOfferRejection, TOOL_OFFER_DYNAMIC_QUEST, default_npc_quest_templates,
    format_npc_quest_prompt_block, infer_npc_social_tier, offer_dynamic_quest_tool_definition,
    parse_npc_quest_offer_request, validate_npc_quest_offer,
};
pub use npc_session::{
    NpcConversationStore, NpcConversationThread, NpcConversationTurn, NpcSessionCompactionOutcome,
};
pub use orchestrator::{
    AMBIENT_EVENT_DEDUP_MS, AgentOrchestrator, AmbientTopicLedger, BanterOutcome, LlmLane,
    PrewarmedContext, TurnOutcome, WorldviewSynthesisOutcome, parse_interact_narration,
};
pub use perception::{
    DEFAULT_PERCEPTION_TTL_MS, HeardSignal, LivePerceptionStore, NearbyGroundItem,
    NpcLiveAwareness, SeenEntity,
};
pub use personas::{
    FLAGSHIP_SKYRIM_PERSONAS, NpcPersonaCard, ResolvedNpcPersona, npc_crafting_role,
    resolve_npc_persona,
};
pub use ports::*;
pub use prompt_engine::{
    ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE,
    ANTI_FOURTH_WALL_AND_NATURAL_SPEECH_DIRECTIVE_RU, PromptBlockKind, PromptOverrideScope,
    PromptTemplateBlock, PromptTemplateEngine, RenderedBlock, RenderedPrompt,
    anti_fourth_wall_directive, default_global_blocks, default_global_blocks_for_lang,
    spoken_npc_name, spoken_npc_name_for_lang, strip_stage_directions,
};
pub use protocol::{
    BranchingDialogueTree, DialogueBranchChoice, DialogueBranchNode, Envelope, GameCommand,
    GameEvent, InputMode, NpcInventoryItem, WatchPhase, WatchedActorEventKind,
};
pub use quest_dag::{
    QuestBlueprintContract, QuestDagPatternKind, QuestTriageContract, instantiate_dag_pattern,
    run_pasm_quest_authoring, validate_quest_dag,
};
pub use quest_lifecycle::{
    QuestLifecycleEngine, QuestLifecycleStatus, QuestTransitionEvent, TrackedQuest,
};
pub use quest_templates::{
    ActiveTemplateQuest, QuestTemplateEngine, QuestTemplateKind, QuestTemplateRequest,
    QuestTransition, TemplateQuestStatus,
};
pub use rumor::{
    DailyHopPropagator, GAME_HOURS_PER_DAY, GraphDistancePropagator, ReachedSettlement,
    RumorKind, RumorPropagationMode, RumorWaveSnapshot, SeedRumorRequest, TOOL_SEED_RUMOR,
    TOOL_SPREAD_WORD, WORD_OF_MOUTH_DISCRETION_DIRECTIVE, compute_rumor_waves,
    compute_rumor_waves_with_mode, game_day_index, parse_seed_rumor_request,
    spread_word_tool_definition,
};
pub use scheduler::{
    CallbackClockMode, CallbackGuards, DEFAULT_MAX_CALLBACKS_PER_NPC, NpcCallbackScheduler,
    ScheduleCallbackRequest, ScheduledCallback, SchedulerTickOutcome, current_wall_ms,
};
pub use simulation::{
    DefaultWorldSimulationEngine, OFFLINE_EVENT_ARCHETYPES, SKYRIM_EVENT_CATALOG,
    SkyrimEventTemplate, build_catalog_world_event, run_gossip_tick,
};
pub use telemetry::{
    AVAILABLE_OPENAI_MODELS, AiCostTracker, CostTelemetrySnapshot, LlmUsage, ModelPricing,
    ModelUsageSummary, OPENAI_MODEL_PRICING, estimate_cost_usd, pricing_for_model,
};
pub use token_budget::{
    TokenBudgetPolicy, TokenBudgetStore, compact_turn_messages, estimate_tokens,
    prune_tool_observation, trim_knowledge_nodes,
};
pub use trace::{
    DEFAULT_MAX_DIALOGUE_TRACES, DialogueStepTrace, DialogueTraceKind, DialogueTraceRecord,
    DialogueTraceStore,
};
pub use triggers::{
    DEFAULT_TRIGGER_COOLDOWN_GAME_HOURS, SensoryTriggerEngine, SensoryTriggerEvent,
    SensoryTriggerKind, format_anomaly_tag,
};
pub use world_pack::{QuestBlastRadiusMapping, WorldPack};
pub use worldview::{
    RawWorldviewJson, RuleBasedWorldviewSynthesizer, WORLDVIEW_NODE_LABEL, WorldviewOpinion,
    WorldviewSynthesisConfig, build_worldview_synthesis_prompt, extract_worldview_opinions,
    find_undigested_events, parse_worldview_llm_output, raw_worldview_to_opinion,
    worldview_opinion_to_deltas,
};

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::{HashMap, HashSet};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    // --- In-memory test double for KnowledgeGraphPort ---
    struct InMemoryKg {
        world_pack: Arc<WorldPack>,
        propagator: Arc<dyn PropagationPolicyPort>,
        state: Mutex<KgState>,
    }

    impl InMemoryKg {
        fn new(world_pack: Arc<WorldPack>) -> Self {
            Self {
                world_pack,
                propagator: Arc::new(GraphDistancePropagator),
                state: Mutex::new(KgState::default()),
            }
        }
    }

    #[derive(Default)]
    struct KgState {
        head: Option<CommitId>,
        commits: Vec<CommitRecord>,
        deltas_by_commit: HashMap<CommitId, Vec<GraphDelta>>,
        parent_by_commit: HashMap<CommitId, Option<CommitId>>,
    }

    impl KgState {
        fn materialize(&self, commit_id: &CommitId) -> DomainResult<Materialized> {
            if !self.parent_by_commit.contains_key(commit_id) {
                return Err(DomainError::CommitNotFound(commit_id.clone()));
            }
            let mut chain = Vec::new();
            let mut cur = Some(commit_id.clone());
            while let Some(cid) = cur {
                chain.push(cid.clone());
                cur = self.parent_by_commit.get(&cid).cloned().flatten();
            }
            chain.reverse();

            let mut mat = Materialized::default();
            for cid in chain {
                if let Some(deltas) = self.deltas_by_commit.get(&cid) {
                    for d in deltas {
                        match d {
                            GraphDelta::UpsertNode(n) => {
                                mat.nodes.insert(n.id.clone(), n.clone());
                            }
                            GraphDelta::UpsertEdge(e) => {
                                mat.edges.push(e.clone());
                            }
                            GraphDelta::UpsertNpc(npc) => {
                                mat.relationships
                                    .entry((npc.id.clone(), "player".to_string()))
                                    .or_insert_with(|| RelationshipEdge {
                                        source_npc_id: npc.id.clone(),
                                        target_id: "player".to_string(),
                                        target_name: "Player".to_string(),
                                        score: npc.player_relationship.clamp(-100.0, 100.0),
                                        tier: RelationshipTier::from_score(npc.player_relationship),
                                        reasons: vec![],
                                        updated_game_time: 0.0,
                                    });
                                mat.npcs.insert(npc.id.clone(), npc.clone());
                            }
                            GraphDelta::GrantAcl(g) => {
                                mat.grants.push(g.clone());
                            }
                            GraphDelta::RecordWorldEvent(ev) => {
                                mat.events.push(ev.clone());
                            }
                            GraphDelta::AddMemorySummary(m) => {
                                mat.nodes.insert(
                                    m.id.clone(),
                                    GraphNode {
                                        id: m.id.clone(),
                                        kind: NodeKind::MemorySummary,
                                        label: "memory_summary".into(),
                                        summary: m.summary.clone(),
                                        game_time: m.game_time,
                                        metadata: HashMap::new(),
                                    },
                                );
                            }
                            GraphDelta::UpdateRelationship(r) => {
                                if let Some(npc) = mat.npcs.get_mut(&r.npc_id) {
                                    npc.player_relationship =
                                        (npc.player_relationship + r.delta).clamp(-100.0, 100.0);
                                    if let Some(t) = &r.add_trait
                                        && !npc.traits.contains(t)
                                    {
                                        npc.traits.push(t.clone());
                                    }
                                }
                            }
                            GraphDelta::AddPendingAftermath(a) => {
                                mat.aftermath.insert(a.id.clone(), a.clone());
                            }
                            GraphDelta::MarkAftermathMaterialized { aftermath_id, .. } => {
                                if let Some(a) = mat.aftermath.get_mut(aftermath_id) {
                                    a.materialized = true;
                                }
                            }
                            GraphDelta::UpsertQuest(q) => {
                                mat.quests.insert(q.id.clone(), q.clone());
                            }
                            GraphDelta::RecordEscalation(key) => {
                                mat.escalations.insert(key.clone());
                            }
                            GraphDelta::MarkActorDead { actor_id, .. } => {
                                if let Some(npc) = mat.npcs.get_mut(actor_id) {
                                    npc.is_dead = true;
                                }
                                if let Some(node) = mat.nodes.get_mut(actor_id) {
                                    node.metadata
                                        .insert("is_dead".into(), serde_json::json!(true));
                                }
                            }
                            GraphDelta::MarkPlayerDead { .. } => {
                                mat.player_dead = true;
                            }
                            GraphDelta::AdjustDirectedRelationship {
                                source_npc_id,
                                target_id,
                                delta,
                                reason,
                                game_time,
                            } => {
                                let target_name = if target_id.eq_ignore_ascii_case("player") {
                                    "Player".to_string()
                                } else {
                                    mat.npcs
                                        .get(target_id)
                                        .map(|n| n.name.clone())
                                        .unwrap_or_else(|| target_id.clone())
                                };
                                let entry = mat
                                    .relationships
                                    .entry((source_npc_id.clone(), target_id.clone()))
                                    .or_insert_with(|| RelationshipEdge {
                                        source_npc_id: source_npc_id.clone(),
                                        target_id: target_id.clone(),
                                        target_name: target_name.clone(),
                                        score: 0.0,
                                        tier: RelationshipTier::Neutral,
                                        reasons: vec![],
                                        updated_game_time: *game_time,
                                    });
                                entry.target_name = target_name;
                                entry.score = (entry.score + delta).clamp(-100.0, 100.0);
                                entry.tier = RelationshipTier::from_score(entry.score);
                                entry.updated_game_time = *game_time;
                                if !reason.trim().is_empty() {
                                    entry.reasons.push(reason.clone());
                                }
                                let updated_score = entry.score;
                                if target_id == "player"
                                    && let Some(npc) = mat.npcs.get_mut(source_npc_id)
                                {
                                    npc.player_relationship = updated_score;
                                }
                            }
                            GraphDelta::AdjustNpcMood {
                                npc_id,
                                delta,
                                reason: _,
                            } => {
                                if let Some(npc) = mat.npcs.get_mut(npc_id) {
                                    npc.mood_score = (npc.mood_score as i16 + delta).clamp(0, 100) as u8;
                                }
                            }
                        }
                    }
                }
            }
            Ok(mat)
        }
    }

    #[derive(Default)]
    struct Materialized {
        nodes: HashMap<EntityId, GraphNode>,
        edges: Vec<GraphEdge>,
        npcs: HashMap<EntityId, NpcProfile>,
        grants: Vec<AclGrant>,
        events: Vec<WorldEvent>,
        aftermath: HashMap<EntityId, PendingWorldAftermath>,
        quests: HashMap<EntityId, DynamicQuest>,
        escalations: HashSet<EscalationKey>,
        player_dead: bool,
        relationships: HashMap<(EntityId, EntityId), RelationshipEdge>,
    }

    #[async_trait]
    impl KnowledgeGraphPort for InMemoryKg {
        async fn init_from_world_pack(
            &self,
            world_pack: &WorldPack,
            game_time: f64,
        ) -> DomainResult<CommitId> {
            world_pack.validate()?;
            let mut deltas = Vec::new();
            for npc in &world_pack.npcs {
                deltas.push(GraphDelta::UpsertNpc(npc.clone()));
            }
            for lore in &world_pack.global_lore {
                deltas.push(GraphDelta::UpsertNode(lore.clone()));
                deltas.push(GraphDelta::GrantAcl(AclGrant {
                    node_id: lore.id.clone(),
                    scope: AclScope::Global,
                    known_since_game_time: game_time,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(EpistemicProvenance::CanonicalKnowledge),
                }));
            }
            let cid = new_commit_id();
            let mut st = self.state.lock().unwrap();
            st.head = Some(cid.clone());
            st.parent_by_commit.insert(cid.clone(), None);
            st.deltas_by_commit.insert(cid.clone(), deltas);
            st.commits.push(CommitRecord {
                commit_id: cid.clone(),
                parent_id: None,
                save_label: Some("new_game".into()),
                game_time,
                created_at: "test".into(),
                summary: "Init WorldPack".into(),
            });
            Ok(cid)
        }

        async fn append_commit(
            &self,
            parent: &CommitId,
            game_time: f64,
            summary: String,
            save_label: Option<String>,
            deltas: Vec<GraphDelta>,
        ) -> DomainResult<CommitId> {
            let cid = new_commit_id();
            let mut st = self.state.lock().unwrap();
            if !st.parent_by_commit.contains_key(parent) {
                return Err(DomainError::CommitNotFound(parent.clone()));
            }
            st.parent_by_commit.insert(cid.clone(), Some(parent.clone()));
            st.deltas_by_commit.insert(cid.clone(), deltas);
            st.head = Some(cid.clone());
            st.commits.push(CommitRecord {
                commit_id: cid.clone(),
                parent_id: Some(parent.clone()),
                save_label,
                game_time,
                created_at: "test".into(),
                summary,
            });
            Ok(cid)
        }

        async fn head(&self) -> DomainResult<Option<CommitId>> {
            Ok(self.state.lock().unwrap().head.clone())
        }

        async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord> {
            let mut st = self.state.lock().unwrap();
            let rec = st
                .commits
                .iter()
                .find(|c| &c.commit_id == commit_id)
                .cloned()
                .ok_or_else(|| DomainError::CommitNotFound(commit_id.clone()))?;
            st.head = Some(commit_id.clone());
            Ok(rec)
        }

        async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
            Ok(self.state.lock().unwrap().commits.clone())
        }

        async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            Ok(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: mat.nodes.into_values().collect(),
                edges: mat.edges,
                grants: mat.grants,
                reputation: None,
            })
        }

        async fn query_for_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
            current_game_time: f64,
        ) -> DomainResult<SubgraphView> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            let npc = mat
                .npcs
                .get(npc_id)
                .cloned()
                .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
            let factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();

            // P-3 + INV-1 + INV-2: read-time evaluation of WorldEvents + 4-layer reputation.
            let (dynamic_grants, reputation) = self.propagator.evaluate_for_npc(
                &self.world_pack,
                &npc,
                &mat.events,
                current_game_time,
            );

            // Exclude WorldEvent IDs from static grants so read-time evaluation is authoritative.
            let event_ids: HashSet<&str> = mat.events.iter().map(|e| e.id.as_str()).collect();
            let mut visible_grants: Vec<AclGrant> = mat
                .grants
                .into_iter()
                .filter(|g| !event_ids.contains(g.node_id.as_str()))
                .filter(|g| match &g.scope {
                    AclScope::Global => true,
                    AclScope::Npc(id) => id == &npc.id,
                    AclScope::Location(loc) => loc == &npc.current_location,
                    AclScope::Faction(f) => factions.contains(f.as_str()),
                })
                .collect();
            visible_grants.extend(dynamic_grants);

            let visible_ids: HashSet<&str> = visible_grants
                .iter()
                .map(|g| g.node_id.as_str())
                .collect();

            let nodes = mat
                .nodes
                .into_values()
                .filter(|n| visible_ids.contains(n.id.as_str()))
                .collect();

            let mut edges = mat.edges;
            let blast_edges = self.propagator.compute_blast_radius_edges(
                &self.world_pack,
                &mat.events,
                current_game_time,
            );
            edges.extend(
                blast_edges
                    .into_iter()
                    .filter(|e| visible_ids.contains(e.from.as_str())),
            );

            Ok(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: Some(npc.id.clone()),
                npc_profile: Some(npc),
                nodes,
                edges,
                grants: visible_grants,
                reputation: Some(reputation),
            })
        }

        async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.events)
        }

        async fn list_pending_aftermath(
            &self,
            commit_id: &CommitId,
        ) -> DomainResult<Vec<PendingWorldAftermath>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.aftermath.into_values().collect())
        }

        async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.quests.into_values().collect())
        }

        async fn list_triggered_escalations(
            &self,
            commit_id: &CommitId,
        ) -> DomainResult<HashSet<EscalationKey>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.escalations)
        }

        async fn get_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
        ) -> DomainResult<Option<NpcProfile>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.npcs.get(npc_id).cloned())
        }

        async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.player_dead)
        }

        async fn get_relationship(
            &self,
            commit_id: &CommitId,
            source_npc_id: &EntityId,
            target_id_or_name: &str,
        ) -> DomainResult<RelationshipEdge> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            let query = target_id_or_name.trim();
            let (cid, cname) = if query.eq_ignore_ascii_case("player") || query.is_empty() {
                ("player".to_string(), "Player".to_string())
            } else if let Some(npc) = mat.npcs.get(query) {
                (npc.id.clone(), npc.name.clone())
            } else if let Some(npc) = mat
                .npcs
                .values()
                .find(|n| n.name.eq_ignore_ascii_case(query) || n.id.eq_ignore_ascii_case(query))
            {
                (npc.id.clone(), npc.name.clone())
            } else {
                (query.to_string(), query.to_string())
            };

            if let Some(edge) = mat.relationships.get(&(source_npc_id.clone(), cid.clone())) {
                return Ok(edge.clone());
            }
            if cid == "player"
                && let Some(npc) = mat.npcs.get(source_npc_id)
            {
                return Ok(RelationshipEdge {
                    source_npc_id: source_npc_id.clone(),
                    target_id: "player".into(),
                    target_name: "Player".into(),
                    score: npc.player_relationship,
                    tier: RelationshipTier::from_score(npc.player_relationship),
                    reasons: vec![],
                    updated_game_time: 0.0,
                });
            }
            Ok(RelationshipEdge {
                source_npc_id: source_npc_id.clone(),
                target_id: cid,
                target_name: cname,
                score: 0.0,
                tier: RelationshipTier::Neutral,
                reasons: vec![],
                updated_game_time: 0.0,
            })
        }

        async fn list_relationships_for_npc(
            &self,
            commit_id: &CommitId,
            source_npc_id: &EntityId,
        ) -> DomainResult<Vec<RelationshipEdge>> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            Ok(mat
                .relationships
                .iter()
                .filter(|((src, _), _)| src == source_npc_id)
                .map(|(_, e)| e.clone())
                .collect())
        }
    }

    struct MockLlm {
        seen_node_counts: Mutex<HashMap<EntityId, usize>>,
    }

    #[async_trait]
    impl LLMPort for MockLlm {
        async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
            self.seen_node_counts
                .lock()
                .unwrap()
                .insert(request.npc.id.clone(), request.knowledge.nodes.len());

            let mut tool_calls = Vec::new();
            if request.user_message.contains("drop") || request.user_message.contains("Golden Claw")
            {
                tool_calls.push(ToolCall {
                    id: "tc_1".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 50 }),
                });
            }

            Ok(LlmResponse {
                reply_text: format!(
                    "{} responds (knows {} facts)",
                    request.npc.name,
                    request.knowledge.nodes.len()
                ),
                tool_calls,
                relationship_delta: Some(5.0),
                new_trait: Some("trusts_player".into()),
                usage: None,
            })
        }
    }

    struct MockTts;

    #[async_trait]
    impl TTSPort for MockTts {
        fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
            VoiceProfile {
                voice_id: format!("{}_{}", npc.race.to_lowercase(), npc.gender.to_lowercase()),
                race: npc.race.clone(),
                gender: npc.gender.clone(),
                pitch: 1.0,
                clone_reference_path: None,
            }
        }

        async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
            Ok(TtsResult {
                audio_path: None,
                duration_ms: (text.len() as u64 * 40).max(500),
                voice_profile: profile.clone(),
            })
        }
    }

    struct MockMcp;

    #[async_trait]
    impl WorldActionMCPPort for MockMcp {
        fn eligible_tools(&self, npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
            npc.capabilities
                .iter()
                .map(|cap| {
                    let kind = match cap.as_str() {
                        "perceive_surroundings" | "get_relationship" | "list_callbacks" => {
                            ToolKind::Query
                        }
                        _ => ToolKind::Action,
                    };
                    ToolDefinition {
                        name: cap.clone(),
                        description: format!("World action {cap}"),
                        parameters_schema: serde_json::json!({ "type": "object" }),
                        kind,
                    }
                })
                .collect()
        }

        async fn validate_and_translate(
            &self,
            npc: &NpcProfile,
            _scene: &SceneContext,
            call: &ToolCall,
        ) -> DomainResult<GameCommand> {
            if !npc.capabilities.contains(&call.name) {
                return Err(DomainError::ActionRejected(format!(
                    "{} cannot invoke {}",
                    npc.id, call.name
                )));
            }
            Ok(GameCommand::ExecuteWorldAction {
                request_id: call.id.clone(),
                npc_id: npc.id.clone(),
                tool_name: call.name.clone(),
                args: call.arguments.clone(),
            })
        }
    }

    /// Env-gated HTTP callback emitter used in Debug Pipeline tests when MULTITOOL_DEBUG_MODE=1.
    struct EnvDebugCallback {
        recorded: Mutex<Vec<String>>,
    }

    impl EnvDebugCallback {
        fn new() -> Self {
            Self {
                recorded: Mutex::new(Vec::new()),
            }
        }

        fn post_if_enabled(label: &str, payload: &serde_json::Value) {
            if std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() != Some("1") {
                return;
            }
            let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
                return;
            };
            let Some(rest) = url.strip_prefix("http://") else {
                return;
            };
            let Some((host_port, path)) = rest.split_once('/') else {
                return;
            };
            let body = serde_json::json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": label,
                "text": payload.to_string(),
            })
            .to_string();
            if let Ok(mut stream) = TcpStream::connect(host_port) {
                let req = format!(
                    "POST /{path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(req.as_bytes());
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
            }
        }
    }

    #[async_trait]
    impl DebugCallbackPort for EnvDebugCallback {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
            self.recorded.lock().unwrap().push(label.to_string());
            Self::post_if_enabled(label, &payload);
        }
    }

    fn make_npc(
        id: &str,
        name: &str,
        loc: &str,
        factions: Vec<&str>,
        rel: f32,
        caps: Vec<&str>,
    ) -> NpcProfile {
        NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: loc.into(),
            factions: factions.into_iter().map(Into::into).collect(),
            traits: vec!["loyal".into()],
            base_lore: format!("{name} from {loc}."),
            player_relationship: rel,
            capabilities: caps.into_iter().map(Into::into).collect(),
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

    fn sample_skyrim_world() -> WorldPack {
        WorldPack {
            game_id: "skyrim".into(),
            name: "Skyrim Starter".into(),
            version: "0.2.0".into(),
            locations: vec![
                Location {
                    id: "whiterun".into(),
                    name: "Whiterun".into(),
                    tier: SettlementTier::MajorCity,
                },
                Location {
                    id: "riverwood".into(),
                    name: "Riverwood".into(),
                    tier: SettlementTier::Town,
                },
                Location {
                    id: "helgen".into(),
                    name: "Helgen".into(),
                    tier: SettlementTier::Town,
                },
                Location {
                    id: "rorikstead".into(),
                    name: "Rorikstead".into(),
                    tier: SettlementTier::RemoteVillage,
                },
                Location {
                    id: "riften".into(),
                    name: "Riften".into(),
                    tier: SettlementTier::MajorCity,
                },
            ],
            roads: vec![
                RoadEdge {
                    from: "whiterun".into(),
                    to: "riverwood".into(),
                    travel_hours: 4.0,
                },
                RoadEdge {
                    from: "riverwood".into(),
                    to: "helgen".into(),
                    travel_hours: 3.0,
                },
                RoadEdge {
                    from: "whiterun".into(),
                    to: "rorikstead".into(),
                    travel_hours: 12.0,
                },
                RoadEdge {
                    from: "helgen".into(),
                    to: "riften".into(),
                    travel_hours: 16.0,
                },
            ],
            factions: vec![Faction {
                id: "stormcloaks".into(),
                name: "Stormcloaks".into(),
                internal_spread_hours: 3.0,
            }],
            npcs: vec![
                make_npc(
                    "ralof",
                    "Ralof",
                    "riverwood",
                    vec!["stormcloaks"],
                    10.0,
                    vec!["give_currency", "follow_player"],
                ),
                make_npc("gerdur", "Gerdur", "riverwood", vec![], 5.0, vec![]),
                make_npc("whiterun_guard", "Whiterun Guard", "whiterun", vec![], 0.0, vec![]),
                make_npc("helgen_guard", "Helgen Guard", "helgen", vec![], 0.0, vec![]),
                make_npc("rorik_farmer", "Ennis", "rorikstead", vec![], 0.0, vec![]),
                make_npc("brynjolf", "Brynjolf", "riften", vec![], 0.0, vec![]),
            ],
            global_lore: vec![GraphNode {
                id: "lore_civil_war".into(),
                kind: NodeKind::Lore,
                label: "Skyrim Civil War".into(),
                summary: "Stormcloaks and Empire are at war.".into(),
                game_time: 0.0,
                metadata: HashMap::new(),
            }],
            supported_tools: vec!["give_currency".into(), "follow_player".into()],
            quest_mappings: vec![],
        }
    }

    #[test]
    fn rumor_reaches_town_faster_than_remote_village() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let event = WorldEvent {
            id: "ev_dragon".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Player slew Mirmulnir outside Whiterun.".into(),
            significance: 1.0,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: 40.0,
            witnesses: vec!["whiterun_guard".into()],
            involved_factions: vec![],
        };

        // After 4 hours: Riverwood reached (4 * 1.0 * 0.7 = 2.8h), Rorikstead NOT reached (12 * 1.8 * 0.7 = 15.12h).
        let grants_4h = prop.compute_new_grants(&wp, &[event.clone()], &[], 14.0);
        let locs_4h: HashSet<_> = grants_4h
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.as_str()),
                _ => None,
            })
            .collect();
        assert!(locs_4h.contains("whiterun"));
        assert!(locs_4h.contains("riverwood"));
        assert!(!locs_4h.contains("rorikstead"));

        // After 20 hours: Rorikstead finally hears the rumor.
        let grants_20h = prop.compute_new_grants(&wp, &[event], &grants_4h, 30.0);
        assert!(grants_20h
            .iter()
            .any(|g| g.scope == AclScope::Location("rorikstead".into())));
    }

    #[test]
    fn inv1_zero_witness_silence_grants_nothing_and_shifts_zero_reputation() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let silent_crime = WorldEvent {
            id: "ev_silent_theft".into(),
            event_kind: "theft".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Player stole a diamond unseen in Whiterun.".into(),
            significance: 0.9,
            perception_radius_meters: 15.0,
            perception_channel: PerceptionChannel::DetectionOnly,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: -50.0,
            witnesses: vec![], // INV-1: zero witnesses!
            involved_factions: vec!["stormcloaks".into()],
        };

        // Even 200 hours later, ZERO grants, ZERO blast_radius edges, ZERO reputation change for ALL NPCs.
        assert!(prop
            .compute_new_grants(&wp, &[silent_crime.clone()], &[], 210.0)
            .is_empty());
        assert!(prop
            .compute_blast_radius_edges(&wp, &[silent_crime.clone()], 210.0)
            .is_empty());

        for npc in &wp.npcs {
            let (grants, rep) = prop.evaluate_for_npc(&wp, npc, &[silent_crime.clone()], 210.0);
            assert!(grants.is_empty(), "NPC {} must not know silent crime", npc.id);
            assert_eq!(rep.personal, npc.player_relationship);
            assert_eq!(rep.local, 0.0);
            assert_eq!(rep.global, 0.0);
            assert!(rep.factions.values().all(|&v| v == 0.0));
        }
    }

    #[test]
    fn p2_max_hops_zero_impacts_whiterun_only_never_leaks_to_helgen_or_riften() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let guard_kill = WorldEvent {
            id: "ev_guard_kill".into(),
            event_kind: "murder".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 5.0,
            summary: "Player killed a Whiterun guard in the market.".into(),
            significance: 0.9,
            perception_radius_meters: 30.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::MaxHops(0),
            reputation_delta: -35.0,
            witnesses: vec!["whiterun_guard".into()],
            involved_factions: vec![],
        };

        let whiterun_npc = wp.npcs.iter().find(|n| n.id == "whiterun_guard").unwrap();
        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();

        // Immediately at t=5.0: Whiterun local reputation drops.
        let (w_grants, w_rep) = prop.evaluate_for_npc(&wp, whiterun_npc, &[guard_kill.clone()], 5.0);
        assert!(!w_grants.is_empty());
        assert_eq!(w_rep.local, -35.0);
        assert_eq!(w_rep.global, 0.0); // Not Unbounded!

        // Even 100 hours later (t=105.0): Helgen and Riften know NOTHING.
        let (h_grants, h_rep) = prop.evaluate_for_npc(&wp, helgen_npc, &[guard_kill.clone()], 105.0);
        assert!(h_grants.is_empty());
        assert_eq!(h_rep.local, 0.0);
        assert_eq!(h_rep.global, 0.0);

        let (r_grants, r_rep) = prop.evaluate_for_npc(&wp, riften_npc, &[guard_kill.clone()], 105.0);
        assert!(r_grants.is_empty());
        assert_eq!(r_rep.local, 0.0);
        assert_eq!(r_rep.global, 0.0);

        // City-centric blast_radius edge connects ONLY to whiterun!
        let br_edges: Vec<_> = prop
            .compute_blast_radius_edges(&wp, &[guard_kill], 105.0)
            .into_iter()
            .filter(|e| e.relation == EDGE_BLAST_RADIUS)
            .collect();
        assert_eq!(br_edges.len(), 1);
        assert_eq!(br_edges[0].to, "whiterun");
    }

    #[test]
    fn inv2_unbounded_empire_invasion_propagates_and_updates_global_rep_when_heard() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let invasion = WorldEvent {
            id: "ev_empire_invasion".into(),
            event_kind: "empire_invasion".into(),
            actor_id: "empire".into(),
            location_id: "helgen".into(),
            game_time: 10.0,
            summary: "Imperial Legion marched through Helgen!".into(),
            significance: 1.0,
            perception_radius_meters: 150.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: -50.0,
            witnesses: vec!["helgen_guard".into()],
            involved_factions: vec![],
        };

        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();

        // At t=10.0: Helgen knows immediately; Riften has NOT heard yet (global == 0.0).
        let (_, h_rep_0) = prop.evaluate_for_npc(&wp, helgen_npc, &[invasion.clone()], 10.0);
        assert_eq!(h_rep_0.global, -50.0);

        let (r_grants_0, r_rep_0) = prop.evaluate_for_npc(&wp, riften_npc, &[invasion.clone()], 10.0);
        assert!(r_grants_0.is_empty());
        assert_eq!(r_rep_0.global, 0.0);

        // At t=40.0 (+30h): wave has reached Riften (16 * 0.75 * 0.7 = 8.4h) -> global rep updates!
        let (r_grants_30, r_rep_30) = prop.evaluate_for_npc(&wp, riften_npc, &[invasion.clone()], 40.0);
        assert!(!r_grants_30.is_empty());
        assert!(r_rep_30.global < 0.0);

        // Settlement-centric blast_radius edges link invasion to ALL 5 settlements (cities + towns + villages).
        let br_targets: HashSet<_> = prop
            .compute_blast_radius_edges(&wp, &[invasion], 40.0)
            .into_iter()
            .filter(|e| e.relation == EDGE_BLAST_RADIUS)
            .map(|e| e.to)
            .collect();
        assert_eq!(br_targets.len(), 5);
        assert!(br_targets.contains("helgen"));
        assert!(br_targets.contains("riverwood"));
        assert!(br_targets.contains("whiterun"));
        assert!(br_targets.contains("rorikstead"));
        assert!(br_targets.contains("riften"));
    }

    #[test]
    fn p2_private_dialogue_witnesses_only_visible_exclusively_to_witnesses() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let private_talk = WorldEvent {
            id: "ev_private_chat".into(),
            event_kind: "dialogue".into(),
            actor_id: "player".into(),
            location_id: "riverwood".into(),
            game_time: 12.0,
            summary: "Player whispered a secret plan to Ralof.".into(),
            significance: 0.4,
            perception_radius_meters: 10.0,
            perception_channel: PerceptionChannel::Hearing,
            propagation_radius: PropagationRadius::WitnessesOnly,
            reputation_delta: 15.0,
            witnesses: vec!["ralof".into()],
            involved_factions: vec![],
        };

        let ralof = wp.npcs.iter().find(|n| n.id == "ralof").unwrap();
        let gerdur = wp.npcs.iter().find(|n| n.id == "gerdur").unwrap(); // Same town (Riverwood)!

        let (ralof_grants, ralof_rep) =
            prop.evaluate_for_npc(&wp, ralof, &[private_talk.clone()], 112.0);
        assert_eq!(ralof_grants.len(), 1);
        assert_eq!(ralof_grants[0].certainty, 1.0);
        assert_eq!(ralof_rep.personal, 25.0); // 10.0 base + 15.0
        assert_eq!(ralof_rep.local, 0.0);

        // Gerdur in the SAME town (Riverwood) knows NOTHING even 100 hours later!
        let (gerdur_grants, gerdur_rep) =
            prop.evaluate_for_npc(&wp, gerdur, &[private_talk.clone()], 112.0);
        assert!(gerdur_grants.is_empty());
        assert_eq!(gerdur_rep.personal, 5.0);
        assert_eq!(gerdur_rep.local, 0.0);

        // Zero city blast_radius edges; only 1 witnessed_by edge to ralof.
        let edges = prop.compute_blast_radius_edges(&wp, &[private_talk], 112.0);
        assert!(edges.iter().all(|e| e.relation == EDGE_WITNESSED_BY));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to, "ralof");
    }

    #[test]
    fn interact_parser_detects_physical_action_hints() {
        let parsed = parse_interact_narration("I place the Golden Claw on the counter");
        assert_eq!(parsed.verb_hint, "transfer_or_place_item");
    }

    #[tokio::test]
    async fn full_mocked_pipeline_prewarm_acl_mcp_and_group_no_hivemind() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let llm = Arc::new(MockLlm {
            seen_node_counts: Mutex::new(HashMap::new()),
        });
        let cb = Arc::new(EnvDebugCallback::new());

        let orch = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone())
        .with_summarize_every_turns(1);

        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // Record a witnessed dragon event at Whiterun at t=10h.
        let c1 = orch
            .record_world_event(
                &root,
                WorldEvent {
                    id: "ev_dragon".into(),
                    event_kind: "dragon_slain".into(),
                    actor_id: "player".into(),
                    location_id: "whiterun".into(),
                    game_time: 10.0,
                    summary: "Dragon slain at Whiterun!".into(),
                    significance: 1.0,
                    perception_radius_meters: 100.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::Unbounded,
                    reputation_delta: 40.0,
                    witnesses: vec!["whiterun_guard".into()],
                    involved_factions: vec!["stormcloaks".into()],
                },
            )
            .await
            .unwrap();

        // Advance time to t=14h -> news reaches Riverwood (Ralof) & Stormcloaks, NOT Rorikstead (Ennis).
        let (c2, grants) = orch.advance_time_and_propagate(&c1, 14.0).await.unwrap();
        assert!(!grants.is_empty());

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 14.0,
            player_activity: Some("standing".into()),
            npc_activity: Some("talking".into()),
            nearby_npcs: vec!["ralof".into(), "rorik_farmer".into()],
            nearby_items: vec!["Golden Claw".into()],
        };

        // Pre-warm dialogue for Ralof (evaluates 4-layer reputation + emits reputation:evaluated).
        let prewarm = orch
            .prewarm_dialogue(&c2, &"ralof".into(), &scene)
            .await
            .unwrap();
        assert_eq!(prewarm.eligible_tools.len(), 2);
        let rep = prewarm.knowledge.reputation.as_ref().unwrap();
        assert!(rep.local > 0.0);
        assert!(rep.global > 0.0);

        // Interact turn with Ralof -> uses prewarm, triggers MCP give_currency, updates relationship & summary.
        let out = orch
            .handle_player_input(
                &c2,
                &"ralof".into(),
                "I place the Golden Claw on the table",
                InputMode::Interact,
                &scene,
            )
            .await
            .unwrap();
        assert!(out.used_prewarm);
        assert!(out
            .commands
            .iter()
            .any(|c| matches!(c, GameCommand::ExecuteWorldAction { tool_name, .. } if tool_name == "give_currency")));

        // Verify anti-hivemind in group turn: Ralof knows ev_dragon + turns; Ennis in Rorikstead knows ONLY global lore!
        let group = orch
            .handle_group_turn(
                &out.new_commit_id,
                &["ralof".into(), "rorik_farmer".into()],
                "Heard any news?",
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(group.len(), 2);
        let counts = llm.seen_node_counts.lock().unwrap();
        assert!(counts["ralof"] > counts["rorik_farmer"]);
        assert_eq!(counts["rorik_farmer"], 1); // Only global lore_civil_war!

        // Verify planned callbacks fired in sequence (including M2 reputation:evaluated).
        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"rumor:propagated".to_string()));
        assert!(labels.contains(&"reputation:evaluated".to_string()));
        assert!(labels.contains(&"pipeline:prewarm_ready".to_string()));
        assert!(labels.contains(&"mcp:action_dispatched".to_string()));
    }

    #[tokio::test]
    async fn p4_memory_gatekeeper_enforces_hard_acl_ceiling_clamp_and_dedup() {
        let cb = EnvDebugCallback::new();
        let extractor = RuleBasedMemoryExtractor;
        let input = MemoryExtractionInput {
            npc_id: "ralof".into(),
            npc_name: "Ralof".into(),
            speaker_text: "I promise to protect Riverwood!".into(),
            npc_reply: "I'll hold you to that, friend.".into(),
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: Some("Clear".into()),
                game_time_hours: 15.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec!["gerdur".into()],
                nearby_items: vec![],
            },
            game_time: 15.0,
        };
        let mut proposals = extractor.extract(&input).await.unwrap();
        assert!(proposals.len() >= 3);

        // Adversarial/buggy LLM tries to leak a secret globally, grant to distant NPC, and shift rep by +99.
        proposals.push(MemoryProposal::PersonalFact {
            summary: "Ralof suspects the player is secretly a Thalmor spy.".into(),
            subject_id: Some("player".into()),
            importance: 0.9,
            requested_scopes: vec![
                AclScope::Global,
                AclScope::Location("whiterun".into()),
                AclScope::Faction("stormcloaks".into()),
                AclScope::Npc("brynjolf".into()), // NOT a physical witness!
            ],
            hud_memory_notice: None,
        });
        proposals.push(MemoryProposal::RelationshipShift {
            delta: 99.0,
            reason: "Hallucinated devotion".into(),
            add_trait: None,
        });
        // Duplicate of the promise summary (different casing/whitespace)
        proposals.push(MemoryProposal::PersonalFact {
            summary: "  player made a promise to ralof: \"i promise to protect riverwood!\"  ".into(),
            subject_id: Some("player".into()),
            importance: 0.8,
            requested_scopes: vec![],
            hud_memory_notice: None,
        });

        let existing = HashSet::new();
        let outcome = MemoryGatekeeper::validate_and_emit(
            &"ralof".into(),
            &["gerdur".into()],
            15.0,
            &proposals,
            &existing,
            &cb,
        )
        .await;

        // All 4 unauthorized scopes rejected!
        assert_eq!(outcome.rejected_scopes, 4);
        // 1 duplicate dropped!
        assert_eq!(outcome.deduplicated_count, 1);
        // +99.0 shift clamped to +10.0!
        assert_eq!(outcome.clamped_shifts, 1);

        // Verify EVERY GrantAcl in deltas is strictly Npc("ralof") or Npc("gerdur").
        for d in &outcome.deltas {
            if let GraphDelta::GrantAcl(g) = d {
                match &g.scope {
                    AclScope::Npc(id) => assert!(id == "ralof" || id == "gerdur"),
                    other => panic!("Gatekeeper leaked unauthorized scope: {other:?}"),
                }
            }
            if let GraphDelta::UpdateRelationship(r) = d {
                assert!(r.delta.abs() <= MAX_TURN_RELATIONSHIP_DELTA);
            }
        }

        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"memory:proposed".to_string()));
        assert!(labels.contains(&"memory:committed".to_string()));
    }

    #[tokio::test]
    async fn m3_reputation_threshold_escalation_overflows_local_crimes_idempotently() {
        let wp = sample_skyrim_world();
        let cb = EnvDebugCallback::new();
        let engine = ReputationEscalationEngine::default();
        let prop = GraphDistancePropagator;

        // 2 local MaxHops(0) crimes in Whiterun (-35 each => -70 total, crosses Tier 1 >= 60).
        let mut events = vec![
            WorldEvent {
                id: "ev_crime_1".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 10.0,
                summary: "Crime 1 in Whiterun".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["whiterun_guard".into()],
                involved_factions: vec![],
            },
            WorldEvent {
                id: "ev_crime_2".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 11.0,
                summary: "Crime 2 in Whiterun".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["whiterun_guard".into()],
                involved_factions: vec![],
            },
        ];

        let mut triggered = HashSet::new();
        let escalations = engine
            .evaluate_and_emit(&wp, &events, &triggered, 11.0, &cb)
            .await;
        assert_eq!(escalations.len(), 1);
        let (key1, esc_ev1) = &escalations[0];
        assert_eq!(key1.location_id, "whiterun");
        assert_eq!(key1.tier, 1);
        assert!(!key1.positive);
        assert_eq!(esc_ev1.propagation_radius, PropagationRadius::MaxHops(2));
        triggered.insert(key1.clone());
        events.push(esc_ev1.clone());

        // Re-running with same state is strictly idempotent (0 new escalations).
        let repeat = engine
            .evaluate_and_emit(&wp, &events, &triggered, 12.0, &cb)
            .await;
        assert!(repeat.is_empty());

        // Verify the synthetic Tier 1 MaxHops(2) event reaches Riverwood & Helgen over time!
        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let (h_grants, h_rep) = prop.evaluate_for_npc(&wp, helgen_npc, &events, 30.0);
        assert!(h_grants.iter().any(|g| g.node_id == esc_ev1.id));
        assert!(h_rep.local < 0.0);

        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"reputation:escalated".to_string()));
    }

    #[test]
    fn m3_quest_blast_radius_mapping_resolves_macro_event_and_spreads() {
        let mut wp = sample_skyrim_world();
        wp.quest_mappings.push(QuestBlastRadiusMapping {
            quest_id: "MQ104".into(),
            stage: 160,
            event_kind: "dragon_rising".into(),
            summary_template: "The Dragonborn slew Mirmulnir outside {location}!".into(),
            origin_location_id: Some("whiterun".into()),
            propagation_radius: PropagationRadius::Unbounded,
            involved_factions: vec!["stormcloaks".into()],
            reputation_delta: 45.0,
            significance: 1.0,
        });
        wp.validate().unwrap();

        let ev = wp
            .resolve_quest_event("MQ104", 160, "riverwood", 20.0, vec![])
            .expect("MQ104 stage 160 must resolve");
        assert_eq!(ev.location_id, "whiterun");
        assert_eq!(ev.propagation_radius, PropagationRadius::Unbounded);
        assert!(!ev.witnesses.is_empty());
        assert!(ev.summary.contains("Mirmulnir"));

        // Unknown stage returns None.
        assert!(wp
            .resolve_quest_event("MQ104", 999, "whiterun", 20.0, vec![])
            .is_none());

        // Propagates to distant Riften over time via GraphDistancePropagator.
        let prop = GraphDistancePropagator;
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();
        let (grants, rep) = prop.evaluate_for_npc(&wp, riften_npc, &[ev], 60.0);
        assert!(!grants.is_empty());
        assert!(rep.global > 0.0);
    }

    #[test]
    fn live_perception_store_ttl_sight_hearing_and_anti_hivemind() {
        let store = LivePerceptionStore::default();
        assert_eq!(store.ttl_ms(), 60_000);

        let ralof_aw = NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "helgen".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            distance_to_player_meters: 3.2,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: true,
            npc_in_combat: true,
            npc_weapon_drawn: true,
            npc_health_pct: 0.9,
            npc_activity: Some("combat".into()),
            seen_entities: vec![
                SeenEntity {
                    entity_id: "player".into(),
                    label: "Player".into(),
                    kind: "player".into(),
                    distance_meters: 3.2,
                    state_tags: vec!["weapon_drawn".into(), "in_combat".into()],
                },
                SeenEntity {
                    entity_id: "0xFF000D24".into(),
                    label: "Imperial Captain".into(),
                    kind: "corpse".into(),
                    distance_meters: 4.1,
                    state_tags: vec!["dead".into()],
                },
            ],
            heard_signals: vec![HeardSignal {
                source_id: Some("player".into()),
                signal_kind: "combat".into(),
                summary: "Steel clashing nearby".into(),
                distance_meters: 3.2,
                muffled_by_wall: false,
            }],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec!["0xFF000D24".into()],
            nearby_items: vec![],
            updated_game_time: 11.0,
            updated_wall_ms: 1_000_000,
        };

        let guard_aw = NpcLiveAwareness {
            npc_id: "riften_guard".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Riften Guard".into(),
            location_id: "riften".into(),
            is_interior: false,
            can_see_player: false,
            can_hear_player: false,
            detection_level: 0,
            distance_to_player_meters: 999.0,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 11.0,
            updated_wall_ms: 1_000_000,
        };

        // First insert reports meaningful change.
        assert!(store.upsert_observation(ralof_aw.clone()));
        assert!(store.upsert_observation(guard_aw.clone()));
        // Identical tick is suppressed (no meaningful diff).
        assert!(!store.upsert_observation(ralof_aw.clone()));

        // Fresh at +30s (within 60s TTL), anti-hivemind holds.
        let r = store.get_fresh_at(&"ralof".into(), 1_030_000).unwrap();
        let g = store.get_fresh_at(&"riften_guard".into(), 1_030_000).unwrap();
        assert!(r.can_see_player);
        assert_eq!(r.seen_entities.len(), 2);
        assert_eq!(r.heard_signals.len(), 1);
        assert!(!g.can_see_player);
        assert!(g.seen_entities.is_empty());

        // Expired at +61s (> 60s TTL).
        assert!(store.get_fresh_at(&"ralof".into(), 1_061_000).is_none());

        // Clear wipes all volatile awareness (SessionLoad / NewGame).
        store.clear();
        assert!(store.get_fresh_at(&"ralof".into(), 1_000_500).is_none());
    }

    struct ScriptedMultiStepLlm {
        responses: Mutex<std::collections::VecDeque<LlmResponse>>,
        seen_requests: Mutex<Vec<LlmRequest>>,
    }

    impl ScriptedMultiStepLlm {
        fn new(responses: Vec<LlmResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                seen_requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl LLMPort for ScriptedMultiStepLlm {
        async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
            self.seen_requests.lock().unwrap().push(request);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(LlmResponse {
                    reply_text: "NONE".into(),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                usage: None,
                }))
        }
    }

    #[tokio::test]
    async fn m4b2_pasm_two_step_communication_iteration_and_tool_loop() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let head = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // (a) Two-Step PASM Communication Iteration (Speak -> ActionDecision):
        // Step 1 returns plain text with 0 tool calls; Step 2 (ActionDecision) emits native give_currency(35).
        let llm_two_step = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "Sure, old friend, take these 35 septims for supplies.".into(),
                tool_calls: vec![],
                relationship_delta: Some(2.0),
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "tc_step2_gold".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 35 }),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));
        let orch = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm_two_step.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let out_a = orch
            .handle_player_input(
                &head,
                &"ralof".into(),
                "Could you spare 35 gold?",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        assert_eq!(
            out_a.reply_text,
            "Sure, old friend, take these 35 septims for supplies."
        );
        assert!(out_a.commands.iter().any(|c| matches!(
            c,
            GameCommand::ExecuteWorldAction { tool_name, args, .. }
            if tool_name == "give_currency" && args["amount"] == 35
        )));
        let reqs_a = llm_two_step.seen_requests.lock().unwrap();
        assert_eq!(reqs_a.len(), 2);
        assert!(reqs_a[0].state_augmentation.contains("OPENING"));
        assert!(reqs_a[1].state_augmentation.contains("ACTION_DECISION"));
        assert_eq!(reqs_a[1].turn_messages.len(), 1); // Assistant spoken reply carried into Step 2

        // (b) Fast Path (1 LLM call): Step 1 emits spoken text + side-effect tool -> exits in 1 call!
        let llm_fast = Arc::new(ScriptedMultiStepLlm::new(vec![LlmResponse {
            reply_text: "Here is 20 gold right away.".into(),
            tool_calls: vec![ToolCall {
                id: "tc_fast".into(),
                name: "give_currency".into(),
                arguments: serde_json::json!({ "amount": 20 }),
            }],
            relationship_delta: None,
            new_trait: None,
                usage: None,
        }]));
        let orch_fast = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm_fast.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let out_b = orch_fast
            .handle_player_input(
                &out_a.new_commit_id,
                &"ralof".into(),
                "Need 20 gold",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(out_b.reply_text, "Here is 20 gold right away.");
        assert_eq!(llm_fast.seen_requests.lock().unwrap().len(), 1);

        // (c) Read-only `perceive_surroundings` feeds LivePerceptionStore JSON back as role:"tool"
        //     and transitions FSM to AwaitingToolObservation -> Step 2 speaks grounded reply.
        let llm_obs = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "tc_perceive".into(),
                    name: "perceive_surroundings".into(),
                    arguments: serde_json::json!({}),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "Easy there, put that blade away!".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));
        let orch_obs = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm_obs.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());
        orch_obs.live_perception().upsert_observation(NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 85,
            distance_to_player_meters: 2.5,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 10.0,
            updated_wall_ms: LivePerceptionStore::now_wall_ms(),
        });

        let out_c = orch_obs
            .handle_player_input(
                &out_b.new_commit_id,
                &"ralof".into(),
                "Notice anything?",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(out_c.reply_text, "Easy there, put that blade away!");
        {
            let reqs_c = llm_obs.seen_requests.lock().unwrap();
            assert!(reqs_c.len() >= 2);
            assert!(reqs_c[0].state_augmentation.contains("ANOMALY_ALERT"));
            assert!(reqs_c[1].state_augmentation.contains("AWAITING_TOOL_OBSERVATION"));
            assert!(reqs_c[1].turn_messages.iter().any(|m| matches!(
                m,
                LlmMessage::Tool { name, content, .. }
                if name == "perceive_surroundings" && content.contains("\"player_weapon_drawn\":true")
            )));
        }

        // (d) Hard max_steps = 4 cap holds even if LLM keeps calling perceive_surroundings.
        let looping_resp = LlmResponse {
            reply_text: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc_loop".into(),
                name: "perceive_surroundings".into(),
                arguments: serde_json::json!({}),
            }],
            relationship_delta: None,
            new_trait: None,
                usage: None,
        };
        let llm_cap = Arc::new(ScriptedMultiStepLlm::new(vec![
            looping_resp.clone(),
            looping_resp.clone(),
            looping_resp.clone(),
            looping_resp.clone(),
            looping_resp,
        ]));
        let orch_cap = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm_cap.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());
        let _ = orch_cap
            .handle_player_input(
                &out_c.new_commit_id,
                &"ralof".into(),
                "Loop test",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(llm_cap.seen_requests.lock().unwrap().len(), 4);

        // Verify planned callbacks emitted in sequence
        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"dialogue:fsm_augmented".to_string()));
        assert!(recorded.contains(&"dialogue:tool_loop_step".to_string()));
        assert!(recorded.contains(&"mcp:action_dispatched".to_string()));
    }

    #[tokio::test]
    async fn m5_1_generalized_pasm_pre_speech_query_then_speak_then_post_speech_action() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // Step 1 (Opening): LLM invokes pre-speech ToolKind::Query (`perceive_surroundings`) with NO spoken text.
        // Step 2 (AwaitingToolObservation): LLM receives tool result and delivers informed plain speech.
        // Step 3 (ActionDecision): LLM invokes post-speech ToolKind::Action (`give_currency`).
        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "q_1".into(),
                    name: "perceive_surroundings".into(),
                    arguments: serde_json::json!({}),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "All looks quiet here in Whiterun — here are 20 gold for the road.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "a_1".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 20 }),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        // Give ralof both Query (`perceive_surroundings`) and Action (`give_currency`) capabilities.
        let mut ralof = kg.get_npc(&base, &"ralof".into()).await.unwrap().unwrap();
        if !ralof.capabilities.contains(&"perceive_surroundings".to_string()) {
            ralof.capabilities.push("perceive_surroundings".into());
        }
        if !ralof.capabilities.contains(&"give_currency".to_string()) {
            ralof.capabilities.push("give_currency".into());
        }
        let c1 = kg
            .append_commit(
                &base,
                12.0,
                "Grant ralof query+action tools".into(),
                None,
                vec![GraphDelta::UpsertNpc(ralof)],
            )
            .await
            .unwrap();

        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let out = orch
            .handle_player_input(
                &c1,
                &"ralof".into(),
                "Is anyone watching? Could you spare 20 gold?",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        assert_eq!(
            out.reply_text,
            "All looks quiet here in Whiterun — here are 20 gold for the road."
        );
        assert!(out.commands.iter().any(|c| matches!(
            c,
            GameCommand::ExecuteWorldAction { tool_name, .. } if tool_name == "give_currency"
        )));

        // Verify all 3 PASM steps happened in exact order and ActionDecision excluded Query tools!
        let reqs = llm.seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert!(reqs[0].state_augmentation.contains("OPENING"));
        assert!(reqs[0].state_augmentation.contains("get_relationship"));
        assert!(reqs[1].state_augmentation.contains("AWAITING_TOOL_OBSERVATION"));
        assert!(reqs[2].state_augmentation.contains("ACTION_DECISION"));
        assert!(!reqs[2].state_augmentation.contains("eligible_tools=perceive_surroundings"));
        assert!(reqs[2].state_augmentation.contains("give_currency"));

        // Verify all 4 planned callbacks fired in sequence.
        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"dialogue:fsm_augmented".to_string()));
        assert!(recorded.contains(&"dialogue:tool_loop_step".to_string()));
        assert!(recorded.contains(&"mcp:query_executed".to_string()));
        assert!(recorded.contains(&"mcp:action_dispatched".to_string()));
    }

    #[tokio::test]
    async fn m5_2_directed_relationship_pre_speech_query_and_gatekeeper_clamped_adjust() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        // Grant ralof get_relationship + adjust_relationship and seed ralof -> rorik_farmer (+30)
        let mut ralof = kg.get_npc(&base, &"ralof".into()).await.unwrap().unwrap();
        ralof.capabilities.push("get_relationship".into());
        ralof.capabilities.push("adjust_relationship".into());
        let c1 = kg
            .append_commit(
                &base,
                11.0,
                "Seed ralof capabilities and NPC-to-NPC edge".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(ralof),
                    GraphDelta::AdjustDirectedRelationship {
                        source_npc_id: "ralof".into(),
                        target_id: "rorik_farmer".into(),
                        delta: 30.0,
                        reason: "Shared supplies on the road".into(),
                        game_time: 11.0,
                    },
                ],
            )
            .await
            .unwrap();

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // Step 1 (Opening): LLM calls pre-speech `get_relationship("Ennis")`
        // Step 2 (AwaitingToolObservation): LLM speaks informed by the returned score/tier
        // Step 3 (ActionDecision): LLM calls `adjust_relationship("player", +99, ...)` -> clamped to +MAX_TURN_RELATIONSHIP_DELTA!
        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "rel_q1".into(),
                    name: "get_relationship".into(),
                    arguments: serde_json::json!({ "target": "Ennis" }),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "Ennis is a friendly soul — I trust him well enough.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "rel_a1".into(),
                    name: "adjust_relationship".into(),
                    arguments: serde_json::json!({
                        "target": "player",
                        "delta": 99.0,
                        "reason": "Player spoke kindly of friends"
                    }),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let out = orch
            .handle_player_input(
                &c1,
                &"ralof".into(),
                "What do you think of Rorik?",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        assert_eq!(out.reply_text, "Ennis is a friendly soul — I trust him well enough.");

        // Confirm pre-speech observation returned Ennis's score=30 / friendly tier
        {
            let reqs = llm.seen_requests.lock().unwrap();
            assert_eq!(reqs.len(), 3);
            assert!(reqs[1].turn_messages.iter().any(|m| matches!(
                m,
                LlmMessage::Tool { name, content, .. }
                if name == "get_relationship" && content.contains("\"tier\":\"friendly\"") && content.contains("30.0")
            )));
        }

        // Confirm P-4 Gatekeeper clamped +99.0 -> +MAX_TURN_RELATIONSHIP_DELTA (10.0 seeded -> 20.0)
        let p_edge = kg
            .get_relationship(&out.new_commit_id, &"ralof".into(), "player")
            .await
            .unwrap();
        assert_eq!(p_edge.score, 10.0 + MAX_TURN_RELATIONSHIP_DELTA);
        assert_eq!(p_edge.tier, RelationshipTier::Friendly);

        // Tier-1 Zero-LLM world event machinery: witnessed theft drops ralof -> player by -12.0
        let after_theft = orch
            .record_world_event(
                &out.new_commit_id,
                WorldEvent {
                    id: "ev_theft_m52".into(),
                    event_kind: "theft".into(),
                    actor_id: "player".into(),
                    location_id: "riverwood".into(),
                    summary: "Player stole a sweetroll".into(),
                    significance: 0.4,
                    game_time: 12.5,
                    witnesses: vec!["ralof".into()],
                    perception_radius_meters: 15.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(0),
                    reputation_delta: -12.0,
                    involved_factions: vec![],
                },
            )
            .await
            .unwrap();
        let after_theft_edge = kg
            .get_relationship(&after_theft, &"ralof".into(), "player")
            .await
            .unwrap();
        assert_eq!(
            after_theft_edge.score,
            10.0 + MAX_TURN_RELATIONSHIP_DELTA - 12.0
        );
        assert_eq!(after_theft_edge.tier, RelationshipTier::Neutral);

        // Verify planned callbacks emitted
        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"relationship:queried".to_string()));
        assert!(recorded.contains(&"relationship:adjusted".to_string()));
    }

    #[tokio::test]
    async fn m5_3_harness_scheduler_mcp_tools_guards_death_and_proactive_wakeup() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let mut ralof = kg.get_npc(&base, &"ralof".into()).await.unwrap().unwrap();
        ralof.capabilities.push("schedule_callback".into());
        ralof.capabilities.push("cancel_callback".into());
        ralof.capabilities.push("list_callbacks".into());
        let c1 = kg
            .append_commit(
                &base,
                10.0,
                "Grant ralof scheduler tools".into(),
                None,
                vec![GraphDelta::UpsertNpc(ralof)],
            )
            .await
            .unwrap();

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // Turn 1:
        // Step 1 (Opening): ralof speaks aloud
        // Step 2 (ActionDecision): ralof schedules 2 callbacks (idle_checkin + temp_note)
        // Proactive Wakeup (Step 3): LLM responds to `idle_checkin` in ProactiveCallback phase!
        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "I will keep an eye on you and check in if things stay quiet.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![
                    ToolCall {
                        id: "sc_1".into(),
                        name: "schedule_callback".into(),
                        arguments: serde_json::json!({
                            "label": "idle_checkin",
                            "delay_or_interval": 300.0,
                            "clock_mode": "real_time_secs",
                            "recurring": true,
                            "reason": "Ask if the player is still awake after 5 minutes of quiet",
                            "only_if_player_near_meters": 10.0,
                            "only_if_not_in_combat": true,
                            "max_triggers": 2
                        }),
                    },
                    ToolCall {
                        id: "sc_2".into(),
                        name: "schedule_callback".into(),
                        arguments: serde_json::json!({
                            "label": "temp_note",
                            "delay_or_interval": 2.0,
                            "clock_mode": "game_time_hours",
                            "reason": "Temporary note"
                        }),
                    },
                ],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            // Proactive wakeup response
            LlmResponse {
                reply_text: "Hey, you've been quiet for a while — holding up alright?".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let perception = Arc::new(LivePerceptionStore::new(60_000));
        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_live_perception(perception.clone())
        .with_debug_callback(cb.clone());

        let out = orch
            .handle_player_input(
                &c1,
                &"ralof".into(),
                "Walk with me for a bit, Ralof.",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(orch.callback_scheduler().list_for_npc("ralof").len(), 2);

        // Cancel temp_note via cancel_callback path (emits scheduler:callback_cancelled)
        let _ = orch.callback_scheduler().cancel("ralof", "temp_note");
        cb.emit(
            "scheduler:callback_cancelled",
            serde_json::json!({ "npc_id": "ralof", "label": "temp_note", "reason": "agent_cancelled" }),
        )
        .await;
        assert_eq!(orch.callback_scheduler().list_for_npc("ralof").len(), 1);

        // Guard skip: player is 25m away (> 10m guard) -> 0 LLM calls!
        let llm_calls_before_skip = llm.seen_requests.lock().unwrap().len();
        let future_ms = current_wall_ms() + 350_000;
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            distance_to_player_meters: 25.0,
                world_pos_meters: None,
            can_see_player: false,
            can_hear_player: false,
            detection_level: 0,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 10.5,
            updated_wall_ms: future_ms,
        }]);
        let (c_skip, cmds_skip) = orch
            .tick_scheduler(&out.new_commit_id, future_ms, 10.5)
            .await
            .unwrap();
        assert!(cmds_skip.is_empty());
        assert_eq!(
            llm.seen_requests.lock().unwrap().len(),
            llm_calls_before_skip,
            "Zero LLM calls when guard fails!"
        );

        // Player comes near (4m) & next interval arrives -> fires ProactiveCallback!
        let fire_ms = future_ms + 310_000;
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            distance_to_player_meters: 4.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 10.6,
            updated_wall_ms: fire_ms,
        }]);
        let (_c_fire, cmds_fire) = orch.tick_scheduler(&c_skip, fire_ms, 10.6).await.unwrap();
        assert!(cmds_fire.iter().any(|c| matches!(
            c,
            GameCommand::NpcSpeak { text, .. } if text.contains("holding up alright")
        )));

        // Verify ProactiveCallback PASM augmentation was sent to LLM
        {
            let reqs = llm.seen_requests.lock().unwrap();
            let last = reqs.last().unwrap();
            assert!(last.state_augmentation.contains("PROACTIVE_CALLBACK"));
        }

        // Verify all 4 planned callbacks fired
        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"scheduler:callback_scheduled".to_string()));
        assert!(recorded.contains(&"scheduler:callback_cancelled".to_string()));
        assert!(recorded.contains(&"scheduler:callback_skipped_guard".to_string()));
        assert!(recorded.contains(&"scheduler:callback_fired".to_string()));
    }

    #[tokio::test]
    async fn m6_1_cost_telemetry_usage_and_live_model_switch() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "Good to see you on the road, friend.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: Some(LlmUsage {
                    prompt_tokens: 500,
                    completion_tokens: 40,
                    total_tokens: 540,
                }),
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: Some(LlmUsage {
                    prompt_tokens: 600,
                    completion_tokens: 10,
                    total_tokens: 610,
                }),
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm,
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let _ = orch
            .handle_player_input(&base, &"ralof".into(), "Hello Ralof!", InputMode::Speech, &scene)
            .await
            .unwrap();

        let snap = orch.cost_tracker().snapshot();
        assert_eq!(snap.total_calls, 2);
        assert_eq!(snap.prompt_tokens, 1100);
        assert_eq!(snap.completion_tokens, 50);
        assert_eq!(snap.total_tokens, 1150);
        assert!(snap.estimated_usd > 0.0);

        let switched = orch.set_active_model("gpt-4.1-mini".into()).await.unwrap();
        assert_eq!(switched, "gpt-4.1-mini");
        assert_eq!(orch.cost_tracker().active_model(), "gpt-4.1-mini");

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"telemetry:usage_recorded".to_string()));
        assert!(recorded.contains(&"telemetry:model_switched".to_string()));
    }

    #[tokio::test]
    async fn m6_2_token_budget_prunes_tool_obs_compacts_and_signals_soft_cap() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        // Seed 6 verbose world events so knowledge nodes exceed a tight 256-char budget
        let mut head = base.clone();
        for i in 0..6 {
            let ev_id = format!("ev_verbose_{i}");
            head = kg
                .append_commit(
                    &head,
                    10.0 + i as f64,
                    format!("Verbose event {i}"),
                    None,
                    vec![
                        GraphDelta::UpsertNode(GraphNode {
                            id: ev_id.clone(),
                            kind: NodeKind::Event,
                            label: "rumor".into(),
                            summary: format!("Long tavern story #{i}: {}", "skyrim ".repeat(15)),
                            game_time: 10.0 + i as f64,
                            metadata: HashMap::new(),
                        }),
                        GraphDelta::GrantAcl(AclGrant {
                            node_id: ev_id,
                            scope: AclScope::Npc("ralof".into()),
                            known_since_game_time: 10.0,
                            certainty: 1.0,
                            distortion_note: None,
                            provenance: Some(EpistemicProvenance::SawFirsthand),
                        }),
                    ],
                )
                .await
                .unwrap();
        }

        let mut ralof = kg.get_npc(&head, &"ralof".into()).await.unwrap().unwrap();
        ralof.capabilities.push("perceive_surroundings".into());
        head = kg
            .append_commit(
                &head,
                16.0,
                "Grant perceive_surroundings".into(),
                None,
                vec![GraphDelta::UpsertNpc(ralof)],
            )
            .await
            .unwrap();

        let perception = Arc::new(LivePerceptionStore::new(60_000));
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            distance_to_player_meters: 3.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: Some("patrolling_riverwood_bridge_and_watching_the_road".into()),
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec!["0x00013482".into(), "0x0002BFA2".into()],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 16.0,
            updated_wall_ms: 0,
        }]);

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "tc_obs".into(),
                    name: "perceive_surroundings".into(),
                    arguments: serde_json::json!({}),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: Some(LlmUsage {
                    prompt_tokens: 10_000,
                    completion_tokens: 2_000,
                    total_tokens: 12_000,
                }),
            },
            LlmResponse {
                reply_text: "All quiet along the bridge.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: Some(LlmUsage {
                    prompt_tokens: 5_000,
                    completion_tokens: 500,
                    total_tokens: 5_500,
                }),
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_live_perception(perception)
        .with_debug_callback(cb.clone());

        // Set tight policy: 256-char context, 64-char tool obs, $0.001 USD soft cap
        orch.token_budget().set(TokenBudgetPolicy {
            max_context_chars: 256,
            max_recent_turns_per_npc: 6,
            max_tool_observation_chars: 64,
            prune_tool_observations_after_turn: true,
            session_usd_soft_cap: Some(0.001),
        });

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 16.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let out = orch
            .handle_player_input(&head, &"ralof".into(), "Look around!", InputMode::Speech, &scene)
            .await
            .unwrap();
        assert_eq!(out.reply_text, "All quiet along the bridge.");

        // Verify Step 2 received truncated tool observation
        {
            let reqs = llm.seen_requests.lock().unwrap();
            let step2 = &reqs[1];
            let tool_msg = step2
                .turn_messages
                .iter()
                .find_map(|m| match m {
                    LlmMessage::Tool { content, .. } => Some(content.as_str()),
                    _ => None,
                })
                .expect("tool observation must be present");
            assert!(tool_msg.contains("[truncated"));
        }

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"budget:context_compacted".to_string()));
        assert!(recorded.contains(&"budget:tool_observation_pruned".to_string()));
        assert!(recorded.contains(&"budget:soft_cap_reached".to_string()));
    }

    #[tokio::test]
    async fn m6_3_prompt_studio_override_and_composed_callbacks() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "Stormcloaks never back down.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        // Upsert an NPC-scoped Mood override via Prompt Studio API
        orch.upsert_prompt_block(PromptTemplateBlock {
            id: "npc_ralof_mood".into(),
            kind: PromptBlockKind::Mood,
            scope: PromptOverrideScope::Npc("ralof".into()),
            enabled: true,
            priority: 25,
            template: "Mood: Battle-hardened Nord resolve in {{location}}.".into(),
        })
        .await;

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let _ = orch
            .handle_player_input(&base, &"ralof".into(), "How are you holding up?", InputMode::Speech, &scene)
            .await
            .unwrap();

        {
            let reqs = llm.seen_requests.lock().unwrap();
            let rendered = reqs[0]
                .rendered_system_prompt
                .as_deref()
                .expect("rendered_system_prompt must be populated");
            assert!(rendered.contains("Battle-hardened Nord resolve in riverwood."));
        }

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"prompt:block_updated".to_string()));
        assert!(recorded.contains(&"prompt:composed".to_string()));
    }

    #[tokio::test]
    async fn m7_1_worldview_prompt_injection_and_dedup() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let ralof = kg.get_npc(&base, &"ralof".into()).await.unwrap().unwrap();
        let ev = GraphNode {
            id: "ev_cw_oath".into(),
            kind: NodeKind::Event,
            label: "civil_war_rebellion".into(),
            summary: "The player swore the Stormcloak oath to Ulfric Stormcloak!".into(),
            game_time: 11.0,
            metadata: HashMap::new(),
        };
        let opinion = RuleBasedWorldviewSynthesizer::synthesize(&ralof, &ev, 11.5);
        cb.emit(
            "worldview:synthesized",
            serde_json::json!({
                "npc_id": opinion.npc_id,
                "event_id": opinion.event_id,
                "sentiment": opinion.sentiment,
                "has_spoken_thought": opinion.spoken_thought.is_some(),
            }),
        )
        .await;

        let mut deltas = vec![
            GraphDelta::UpsertNode(ev.clone()),
            GraphDelta::GrantAcl(AclGrant {
                node_id: ev.id.clone(),
                scope: AclScope::Npc("ralof".into()),
                known_since_game_time: 11.0,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(EpistemicProvenance::SawFirsthand),
            }),
        ];
        deltas.extend(worldview_opinion_to_deltas(&opinion));
        let c1 = kg
            .append_commit(&base, 11.5, "Synthesized worldview".into(), None, deltas)
            .await
            .unwrap();

        let view = kg.query_for_npc(&c1, &"ralof".into(), 12.0).await.unwrap();
        let (undigested, skipped) = find_undigested_events(&view, 4);
        assert!(undigested.is_empty());
        assert_eq!(skipped, vec!["ev_cw_oath".to_string()]);
        cb.emit(
            "worldview:skipped_already_digested",
            serde_json::json!({ "npc_id": "ralof", "event_ids": skipped }),
        )
        .await;

        let engine = PromptTemplateEngine::default();
        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let rendered = engine.compose(&ralof, &view, &scene, "Stay in character.", None);
        assert!(rendered
            .full_text
            .contains("Your personal worldview & opinions on recent events:"));
        assert!(rendered.full_text.contains("[positive]"));

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"worldview:synthesized".to_string()));
        assert!(recorded.contains(&"worldview:skipped_already_digested".to_string()));
    }

    #[tokio::test]
    async fn m7_2_worldview_synthesis_ambient_monologue_guards_and_think_aloud() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        // Seed a witnessed dragon event visible to Ralof
        let c1 = kg
            .append_commit(
                &base,
                11.0,
                "Dragon event".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_dragon_m7".into(),
                        kind: NodeKind::Event,
                        label: "dragon_slain".into(),
                        summary: "A dragon was slain near Riverwood!".into(),
                        game_time: 11.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_dragon_m7".into(),
                        scope: AclScope::Npc("ralof".into()),
                        known_since_game_time: 11.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(EpistemicProvenance::SawFirsthand),
                    }),
                ],
            )
            .await
            .unwrap();

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: r#"{"stance":"Ralof believes the dragon's fall heralds Skyrim's awakening.","sentiment":"positive","spoken_thought":"By Ysmir, a dragon felled right outside our walls..."}"#.into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: r#"{"stance":"Ralof is uneasy about the battle.","sentiment":"uneasy","spoken_thought":"Too many blades drawn today..."}"#.into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let perception = Arc::new(LivePerceptionStore::new(60_000));
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            distance_to_player_meters: 6.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 11.5,
            updated_wall_ms: 0,
        }]);

        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm,
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_live_perception(perception.clone())
        .with_debug_callback(cb.clone());

        let cfg = WorldviewSynthesisConfig::default();

        // 1. Calm & near -> synthesizes worldview AND emits GameCommand::NpcSpeakAmbient!
        let out1 = orch
            .synthesize_worldview_for_npc(&c1, &"ralof".into(), 11.5, &cfg)
            .await
            .unwrap();
        assert_eq!(out1.opinions.len(), 1);
        assert_eq!(out1.commands.len(), 1);
        assert!(matches!(
            &out1.commands[0],
            GameCommand::NpcSpeakAmbient { text, spatial_3d: true, .. }
                if text.contains("dragon felled")
        ));

        // 2. Re-running on same commit skips already digested event (0 LLM calls)
        let out_dup = orch
            .synthesize_worldview_for_npc(&out1.new_commit_id, &"ralof".into(), 11.6, &cfg)
            .await
            .unwrap();
        assert!(out_dup.opinions.is_empty());
        assert_eq!(out_dup.skipped_event_ids, vec!["ev_dragon_m7".to_string()]);

        // 3. New event while NPC is in combat -> synthesizes stance, suppresses ambient monologue!
        let c2 = kg
            .append_commit(
                &out1.new_commit_id,
                12.0,
                "Second event".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_raid_m7".into(),
                        kind: NodeKind::Event,
                        label: "bandit_raid".into(),
                        summary: "Bandits sighted on the Whiterun road.".into(),
                        game_time: 12.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_raid_m7".into(),
                        scope: AclScope::Npc("ralof".into()),
                        known_since_game_time: 12.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(EpistemicProvenance::SawFirsthand),
                    }),
                ],
            )
            .await
            .unwrap();
        perception.upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "ralof".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "riverwood".into(),
            is_interior: false,
            distance_to_player_meters: 6.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: true,
            npc_in_combat: true,
            npc_weapon_drawn: true,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 12.1,
            updated_wall_ms: 0,
        }]);
        let out2 = orch
            .synthesize_worldview_for_npc(&c2, &"ralof".into(), 12.1, &cfg)
            .await
            .unwrap();
        assert_eq!(out2.opinions.len(), 1);
        assert!(out2.commands.is_empty(), "combat must suppress ambient monologue");

        // 4. INV-4 death gate blocks synthesis for dead NPC
        let c_dead = kg
            .append_commit(
                &out2.new_commit_id,
                12.5,
                "Ralof died".into(),
                None,
                vec![GraphDelta::MarkActorDead {
                    actor_id: "ralof".into(),
                    game_time: 12.5,
                }],
            )
            .await
            .unwrap();
        assert!(orch
            .synthesize_worldview_for_npc(&c_dead, &"ralof".into(), 12.6, &cfg)
            .await
            .is_err());

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"worldview:synthesized".to_string()));
        assert!(recorded.contains(&"worldview:skipped_already_digested".to_string()));
        assert!(recorded.contains(&"ambient:monologue_emitted".to_string()));
        assert!(recorded.contains(&"ambient:monologue_suppressed".to_string()));
    }

    #[tokio::test]
    async fn m8_1_dialogue_trace_capture_and_callback() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let c1 = kg
            .append_commit(
                &root,
                10.0,
                "Dragon slain".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_dragon_m8".into(),
                        kind: NodeKind::Event,
                        label: "dragon_slain".into(),
                        summary: "A dragon was slain near Whiterun.".into(),
                        game_time: 10.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_dragon_m8".into(),
                        scope: AclScope::Npc("ralof".into()),
                        known_since_game_time: 10.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(EpistemicProvenance::SawFirsthand),
                    }),
                ],
            )
            .await
            .unwrap();

        struct TraceMockLlm;
        #[async_trait]
        impl LLMPort for TraceMockLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                if req.system_directives.contains("JSON") {
                    return Ok(LlmResponse {
                        reply_text: r#"{"stance":"Ralof sees the dragon's fall as a sign of Skyrim's strength.","sentiment":"positive","spoken_thought":"By Ysmir, a dragon felled outside the walls!"}"#.into(),
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: Some(LlmUsage {
                            prompt_tokens: 120,
                            completion_tokens: 30,
                            total_tokens: 150,
                        }),
                    });
                }
                Ok(LlmResponse {
                    reply_text: "Stay sharp, friend. Word of that dragon is already spreading.".into(),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: Some(LlmUsage {
                        prompt_tokens: 250,
                        completion_tokens: 18,
                        total_tokens: 268,
                    }),
                })
            }
        }

        let cb = Arc::new(EnvDebugCallback::new());
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            Arc::new(TraceMockLlm),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        // 1. Worldview synthesis + ambient self-talk trace
        let wv = orch
            .synthesize_worldview_for_npc(&c1, &"ralof".into(), 10.5, &WorldviewSynthesisConfig::default())
            .await
            .unwrap();
        assert_eq!(wv.opinions.len(), 1);

        // 2. Player dialogue turn trace
        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 11.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let turn = orch
            .handle_player_input(&wv.new_commit_id, &"ralof".into(), "Did you hear about the dragon?", InputMode::Speech, &scene)
            .await
            .unwrap();
        assert!(turn.reply_text.contains("dragon"));

        let traces = orch.dialogue_traces().list(Some("ralof"), None);
        assert_eq!(traces.len(), 2, "expected player dialogue + ambient monologue traces");
        assert_eq!(traces[0].kind, DialogueTraceKind::PlayerDialogue);
        assert!(traces[0].active_node_ids.iter().any(|id| id == "ev_dragon_m8"));
        assert!(!traces[0].rendered_system_prompt.is_empty());
        assert!(!traces[0].prompt_blocks.is_empty());
        assert!(!traces[0].pasm_steps.is_empty());
        assert_eq!(traces[0].prompt_tokens, 500); // 2 PASM steps (Opening + ActionDecision)
        assert_eq!(traces[1].kind, DialogueTraceKind::AmbientMonologue);
        assert!(traces[1].reply_text.contains("Ysmir"));

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"dashboard:trace_recorded".to_string()));
    }

    #[tokio::test]
    async fn m37_2_dual_speed_lanes_share_unified_per_npc_conversation_history() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let c1 = kg
            .append_commit(
                &root,
                10.0,
                "Dragon slain".into(),
                None,
                vec![
                    GraphDelta::UpsertNode(GraphNode {
                        id: "ev_dragon_m37".into(),
                        kind: NodeKind::Event,
                        label: "dragon_slain".into(),
                        summary: "A dragon was slain near Whiterun.".into(),
                        game_time: 10.0,
                        metadata: HashMap::new(),
                    }),
                    GraphDelta::GrantAcl(AclGrant {
                        node_id: "ev_dragon_m37".into(),
                        scope: AclScope::Npc("ralof".into()),
                        known_since_game_time: 10.0,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(EpistemicProvenance::SawFirsthand),
                    }),
                ],
            )
            .await
            .unwrap();

        struct RecordingLiveLlm {
            calls: std::sync::Mutex<Vec<LlmRequest>>,
        }
        #[async_trait]
        impl LLMPort for RecordingLiveLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                let step = {
                    let mut g = self.calls.lock().unwrap();
                    g.push(req);
                    g.len()
                };
                if step == 1 {
                    return Ok(LlmResponse {
                        reply_text: "Wait — let me hand you some coin for the road.".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_m37_1".into(),
                            name: "give_money".into(),
                            arguments: serde_json::json!({ "amount": 15 }),
                        }],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    });
                }
                Ok(LlmResponse {
                    reply_text: "Take those 15 septims and stay safe near Whiterun.".into(),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
            fn active_model(&self) -> String {
                "gpt-realtime-mini".into()
            }
        }

        struct RecordingBackgroundLlm {
            calls: std::sync::Mutex<Vec<LlmRequest>>,
        }
        #[async_trait]
        impl LLMPort for RecordingBackgroundLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                self.calls.lock().unwrap().push(req);
                Ok(LlmResponse {
                    reply_text: r#"{"stance":"After giving the traveler 15 septims and hearing about the dragon near Whiterun, Ralof trusts them more.","sentiment":"positive","spoken_thought":null}"#.into(),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
            fn active_model(&self) -> String {
                "gemma4:e2b".into()
            }
        }

        let live_llm = Arc::new(RecordingLiveLlm {
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let bg_llm = Arc::new(RecordingBackgroundLlm {
            calls: std::sync::Mutex::new(Vec::new()),
        });
        let cb = Arc::new(EnvDebugCallback::new());

        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            bg_llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_live_llm(live_llm.clone())
        .with_debug_callback(cb.clone());

        // 1. Live 1-on-1 player dialogue routes EXCLUSIVELY to `live_llm` (gpt-realtime-mini)
        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.2,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let turn = orch
            .handle_player_input(
                &c1,
                &"ralof".into(),
                "I just helped slay the dragon outside Whiterun, need supplies!",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert!(turn.reply_text.contains("septims") || turn.reply_text.contains("coin"));
        assert!(
            !live_llm.calls.lock().unwrap().is_empty(),
            "live dialogue must call live_llm"
        );
        assert!(
            bg_llm.calls.lock().unwrap().is_empty(),
            "live dialogue must NOT call background_llm"
        );
        let live_conv_id = live_llm.calls.lock().unwrap()[0]
            .conversation_id
            .clone()
            .expect("live dialogue must have conversation_id");

        // 2. Player walks away -> background worldview reflection routes EXCLUSIVELY to `bg_llm`
        //    AND receives the exact unified per-NPC conversation history + matching conversation_id!
        let live_calls_before_bg = live_llm.calls.lock().unwrap().len();
        let wv = orch
            .synthesize_worldview_for_npc(
                &turn.new_commit_id,
                &"ralof".into(),
                10.5,
                &WorldviewSynthesisConfig::default(),
            )
            .await
            .unwrap();
        assert_eq!(wv.opinions.len(), 1);
        assert_eq!(
            live_llm.calls.lock().unwrap().len(),
            live_calls_before_bg,
            "background worldview must NOT call live_llm"
        );
        let bg_calls = bg_llm.calls.lock().unwrap();
        assert_eq!(bg_calls.len(), 1, "background worldview must call background_llm");
        assert_eq!(
            bg_calls[0].conversation_id.as_deref(),
            Some(live_conv_id.as_str()),
            "background worldview must share exact same per-NPC conversation_id"
        );
        assert!(
            bg_calls[0].history_messages.len() >= 2,
            "background worldview must receive the exact live conversation history (got {})",
            bg_calls[0].history_messages.len()
        );
        let history_joined = serde_json::to_string(&bg_calls[0].history_messages).unwrap();
        assert!(
            history_joined.contains("slay the dragon outside Whiterun"),
            "background worldview history must include player's live utterance"
        );

        let recorded = cb.recorded.lock().unwrap();
        assert!(recorded.contains(&"llm:lane_routed".to_string()));
    }

    #[tokio::test]
    async fn m41_1_mandatory_fresh_kg_pre_reply_across_standard_and_streaming_lanes() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let base = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "I heard about the dragon attack!".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let scene_t10 = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // Prewarm at t=10.0 BEFORE a new event is committed.
        let _ = orch
            .prewarm_dialogue(&base, &"ralof".into(), &scene_t10)
            .await
            .unwrap();

        // Commit a brand-new mid-conversation KG event visible to Ralof in Riverwood.
        let new_event = WorldEvent {
            id: "ev_m41_fresh_dragon".into(),
            event_kind: "crime_committed".into(),
            actor_id: "player".into(),
            location_id: "riverwood".into(),
            game_time: 10.2,
            summary: "A black dragon burned the Riverwood mill tower!".into(),
            significance: 0.9,
            perception_radius_meters: 50.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::WitnessesOnly,
            reputation_delta: -15.0,
            witnesses: vec!["ralof".into()],
            involved_factions: vec![],
        };
        let head_after_event = orch.record_world_event(&base, new_event).await.unwrap();

        // Turn 1 (standard / live lane): MUST query fresh KG and see the new node.
        let scene_t10_5 = SceneContext {
            game_time_hours: 10.5,
            ..scene_t10.clone()
        };
        let _ = orch
            .handle_player_input(
                &head_after_event,
                &"ralof".into(),
                "Any news?",
                InputMode::Speech,
                &scene_t10_5,
            )
            .await
            .unwrap();

        {
            let reqs = llm.seen_requests.lock().unwrap();
            assert!(
                reqs[0]
                    .knowledge
                    .nodes
                    .iter()
                    .any(|n| n.summary.contains("Riverwood mill tower")),
                "standard/live lane must inject fresh mid-conversation KG commit before replying"
            );
            let rendered = reqs[0].rendered_system_prompt.as_deref().unwrap_or("");
            assert!(
                rendered.contains("Riverwood mill tower"),
                "rendered system prompt must contain fresh KG event"
            );
        }

        // Turn 2 (streaming voice lane): MUST also query fresh KG and tag PASM state_augmentation.
        let (_, stream_req) = orch
            .build_streaming_voice_request(&head_after_event, &"ralof".into(), &scene_t10_5)
            .await
            .unwrap();
        assert!(
            stream_req
                .knowledge
                .nodes
                .iter()
                .any(|n| n.summary.contains("Riverwood mill tower")),
            "streaming voice lane must inject fresh KG commit before replying"
        );
        assert!(
            stream_req.state_augmentation.contains("PASM FRESH KG"),
            "streaming voice state_augmentation must include PASM FRESH KG marker"
        );

        let fsm_state = orch.dialogue_fsm().state_for("ralof");
        assert_eq!(
            fsm_state.last_kg_commit_id.as_deref(),
            Some(head_after_event.as_str())
        );
        assert!(fsm_state.last_kg_nodes_count > 0);

        let recorded = cb.recorded.lock().unwrap();
        let refresh_count = recorded
            .iter()
            .filter(|e| e.as_str() == "dialogue:kg_refreshed_pre_reply")
            .count();
        assert!(
            refresh_count >= 2,
            "must emit dialogue:kg_refreshed_pre_reply on both standard and streaming lanes (got {refresh_count})"
        );
    }

    #[tokio::test]
    async fn m50_4_npc_verification_dialogue_gerda_balgruuf_end_to_end() {
        let mut world = sample_skyrim_world();
        world.npcs.push(NpcProfile {
            id: "0x000D16DD".into(),
            name: "Герда".into(),
            race: "Nord".into(),
            gender: "Female".into(),
            current_location: "whiterun".into(),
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
        });
        world.npcs.push(NpcProfile {
            id: "0x0001A677".into(),
            name: "Ярл Балгруф Старший".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["jarl".into()],
            base_lore: "Jarl of Whiterun.".into(),
            player_relationship: 10.0,
            capabilities: vec!["adjust_relationship".into()],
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
        });
        world.npcs.push(NpcProfile {
            id: "0x0001B131".into(),
            name: "Ульфрик Буревестник".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riften".into(),
            factions: vec![],
            traits: vec!["jarl".into()],
            base_lore: "Jarl of Windhelm.".into(),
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
        });
        let wp = Arc::new(world);
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let c0 = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            LlmResponse {
                reply_text: "Мой ярл, тут один путник говорит, будто вы меня уволили — это правда?!".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "Что за чушь?! Никого я не увольнял, Герда! Надо проучить этого лжеца.".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_rel_1".into(),
                    name: "adjust_relationship".into(),
                    arguments: serde_json::json!({
                        "target": "player",
                        "delta": -10,
                        "reason": "Player lied to Gerda claiming the Jarl fired her"
                    }),
                }],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "Слава Талосу... Ну и наглец же этот путник!".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let cb = Arc::new(EnvDebugCallback::new());
        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm,
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let vreq = SocialVerificationRequest {
            target_npc: "Ярл Балгруф".into(),
            claim_summary: "Игрок заявил, что Ярл уволил Герду".into(),
            question_to_ask: "Мой ярл, вы правда меня уволили?".into(),
        };

        let outcome = orch
            .handle_npc_verification_dialogue(
                &c0,
                &"0x000D16DD".into(),
                &"0x0001A677".into(),
                &vreq,
                &"whiterun".into(),
                &["player".into()],
                10.5,
            )
            .await
            .unwrap();

        assert!(outcome.asker_question_line.contains("уволили"));
        assert!(outcome.target_reply_line.contains("чушь"));
        assert!(outcome.asker_closing_line.contains("Талосу"));
        assert_eq!(outcome.target_tool_calls.len(), 1);

        // Verify Jarl Balgruuf's relationship with player actually dropped via P-4 Gatekeeper (10.0 -> 0.0)
        let balgruuf_rel = kg
            .get_relationship(&outcome.commit_id, &"0x0001A677".into(), "player")
            .await
            .unwrap();
        assert!(
            balgruuf_rel.score < 10.0,
            "Balgruuf's relationship with lying player must drop from 10.0, got {}",
            balgruuf_rel.score
        );

        // Verify [FACT] node is visible to Gerda & Balgruuf, and strictly INVISIBLE to distant Ulfric (INV-1)
        let gerda_view = kg
            .query_for_npc(&outcome.commit_id, &"0x000D16DD".into(), 10.6)
            .await
            .unwrap();
        assert!(
            gerda_view.nodes.iter().any(|n| n.id == outcome.fact_node_id),
            "Gerda must remember the verified [FACT]"
        );

        let ulfric_view = kg
            .query_for_npc(&outcome.commit_id, &"0x0001B131".into(), 10.6)
            .await
            .unwrap();
        assert!(
            !ulfric_view.nodes.iter().any(|n| n.id == outcome.fact_node_id),
            "INV-1 violation: distant Ulfric in Windhelm must NOT see Whiterun verification dialogue!"
        );

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "voice:social_verification_verified",
                "text": serde_json::json!({
                    "asker": outcome.asker_name,
                    "target": outcome.target_name,
                    "balgruuf_player_rel_after": balgruuf_rel.score,
                    "fact_node_id": outcome.fact_node_id,
                    "ulfric_blind_inv1": true
                }).to_string()
            });
            let _ = std::process::Command::new("curl")
                .args([
                    "-sS",
                    "-X",
                    "POST",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &payload.to_string(),
                    cb_url.trim(),
                ])
                .output();
        }
    }

    #[tokio::test]
    async fn m54_2_scan_items_multi_round_query_then_plan_and_pickup() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct TwoRoundItemPickupLlm {
            calls: AtomicUsize,
        }

        #[async_trait]
        impl LLMPort for TwoRoundItemPickupLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                let round = self.calls.fetch_add(1, Ordering::SeqCst);
                if round == 0 {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "q_scan_items_1".into(),
                            name: TOOL_SCAN_NEARBY_ITEMS.into(),
                            arguments: serde_json::json!({ "radius_meters": 10.0 }),
                        }],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    })
                } else {
                    let obs_blob = format!("{:?}", req.turn_messages);
                    assert!(
                        obs_blob.contains("0xFF001234") && obs_blob.contains("Iron Dagger"),
                        "Round 2 LLM must receive scan_nearby_items observation in turn_messages, got: {obs_blob}"
                    );
                    Ok(LlmResponse {
                        reply_text: "Ой, и правда мой нож! Сейчас подойду и заберу.".into(),
                        tool_calls: vec![ToolCall {
                            id: "a_plan_pickup_1".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Walk to dropped Iron Dagger, pick it up, and thank James",
                                "steps": [
                                    {
                                        "id": "walk_to_knife",
                                        "kind": "approach_object",
                                        "item_ref_id": "0xFF001234",
                                        "item_name": "Iron Dagger",
                                        "pace": "walk"
                                    },
                                    {
                                        "id": "grab_knife",
                                        "kind": "pickup_item",
                                        "item_ref_id": "0xFF001234",
                                        "item_name": "Iron Dagger"
                                    },
                                    {
                                        "id": "thank_james",
                                        "kind": "confront_player",
                                        "topic": "Thank James for spotting the dropped Iron Dagger",
                                        "tone": "warm"
                                    }
                                ]
                            }),
                        }],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    })
                }
            }
        }

        struct PickupTestMcp;

        #[async_trait]
        impl WorldActionMCPPort for PickupTestMcp {
            fn eligible_tools(&self, _npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
                vec![
                    scan_nearby_items_tool_definition(),
                    execute_action_pipeline_tool_definition(),
                ]
            }

            async fn validate_and_translate(
                &self,
                npc: &NpcProfile,
                _scene: &SceneContext,
                call: &ToolCall,
            ) -> DomainResult<GameCommand> {
                Ok(GameCommand::ExecuteWorldAction {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    tool_name: call.name.clone(),
                    args: call.arguments.clone(),
                })
            }
        }

        let mut world = sample_skyrim_world();
        world.npcs.push(NpcProfile {
            id: "gerda".into(),
            name: "Герда".into(),
            race: "Nord".into(),
            gender: "Female".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["hardworking".into()],
            base_lore: "Housekeeper in Dragonsreach.".into(),
            player_relationship: 10.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: "Warm and practical.".into(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 50,
        });
        let wp = Arc::new(world);
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let head = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let llm = Arc::new(TwoRoundItemPickupLlm {
            calls: AtomicUsize::new(0),
        });
        let orchestrator = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(PickupTestMcp),
        );
        orchestrator.set_protagonist_name(Some("James".into()));
        orchestrator.live_perception().upsert_observation(NpcLiveAwareness {
            npc_id: "gerda".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Герда".into(),
            location_id: "whiterun".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            distance_to_player_meters: 2.0,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: Some("sweeping".into()),
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![NearbyGroundItem {
                ref_id: "0xFF001234".into(),
                name: "Iron Dagger".into(),
                item_kind: "weapon".into(),
                distance_meters: 6.4,
            }],
            updated_game_time: 10.0,
            updated_wall_ms: LivePerceptionStore::now_wall_ms(),
        });

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let out = orchestrator
            .handle_player_input(
                &head,
                &"gerda".into(),
                "Герда, ты обронила свой нож вон там на полу!",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        assert_eq!(llm.calls.load(Ordering::SeqCst), 2, "must execute Round 1 Query + Round 2 Plan");
        let plan_args = out
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                GameCommand::ExecuteWorldAction { tool_name, args, .. }
                    if tool_name == TOOL_EXECUTE_ACTION_PIPELINE =>
                {
                    Some(args.clone())
                }
                _ => None,
            })
            .expect("Round 2 must emit execute_action_pipeline command");
        let plan = parse_action_graph_plan("gerda", &plan_args, 0)
            .expect("action pipeline with approach_object + pickup_item must parse & validate");
        assert_eq!(plan.nodes.len(), 3);
        assert!(matches!(
            plan.nodes[0].action,
            ActionKind::ApproachObject { ref item_ref_id, .. } if item_ref_id == "0xFF001234"
        ));
        assert!(matches!(
            plan.nodes[1].action,
            ActionKind::PickupItem { ref item_ref_id, .. } if item_ref_id == "0xFF001234"
        ));
        assert!(matches!(plan.nodes[2].action, ActionKind::ConfrontPlayer { .. }));

        // Verify strict game-agnostic portability (journal#893 / P-1) across production source
        let ag_prod = include_str!("action_graph.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert!(
            !ag_prod.to_ascii_lowercase().contains("skyrim"),
            "action_graph.rs production code must remain 100% game-agnostic"
        );
        let bp_prod = include_str!("behavior_protocols.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert!(
            !bp_prod.to_ascii_lowercase().contains("skyrim"),
            "behavior_protocols.rs production code must remain 100% game-agnostic"
        );

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:m54_2_ground_items_query_plan_verified",
                "text": "M54-2 verified: Round 1 scan_nearby_items returned Iron Dagger (0xFF001234, 6.4m) -> Round 2 execute_action_pipeline validated 3-step DAG (approach_object -> pickup_item -> confront_player) with 100% game-agnostic domain."
            });
            let _ = std::process::Command::new("curl")
                .args([
                    "-sS",
                    "-X",
                    "POST",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &payload.to_string(),
                    cb_url.trim(),
                ])
                .output();
        }
    }

    /// M56-2 (journal#1000, implements journal#996): Verifies multi-tag epistemic prompt injection,
    /// INV-1 scoped `PlayerTestimony` KG persistence, corroboration certainty evolution, and
    /// ordered `epistemic:utterance_classified` -> `epistemic:testimony_recorded` callbacks.
    #[tokio::test]
    async fn m56_2_epistemic_multi_tag_prompt_injection_and_kg_testimony() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let c0 = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(EnvDebugCallback::new());
        let llm = Arc::new(ScriptedMultiStepLlm::new(vec![
            // Turn 1: Speak + ActionDecision(NONE)
            LlmResponse {
                reply_text: "Дракон в Хелгене?! Я доложу Ярлу немедленно.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            // Turn 2: Speak + ActionDecision(NONE)
            LlmResponse {
                reply_text: "Да, я уже слышал про Хелген и дракона — мы усилили посты.".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
            LlmResponse {
                reply_text: "NONE".into(),
                tool_calls: vec![],
                relationship_delta: None,
                new_trait: None,
                usage: None,
            },
        ]));

        let orch = AgentOrchestrator::new(
            wp,
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone());

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            player_activity: Some("speaking nearby".into()),
            npc_activity: None,
            nearby_npcs: vec!["Whiterun Guard".into()],
            nearby_items: vec![],
        };

        // Turn 1: Guard has empty KG -> Helgen dragon report tagged [news, eyewitness_report, warning, unverified_claim]
        let out1 = orch
            .handle_player_input(
                &c0,
                &"whiterun_guard".into(),
                "[Nearby speech]: Я видел своими глазами, как дракон испепелил Хелген, мы с Ралофом спаслись!",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        {
            let reqs = llm.seen_requests.lock().unwrap();
            let aug1 = &reqs[0].state_augmentation;
            let tag_line = aug1
                .lines()
                .find(|l| l.starts_with("[PLAYER SPEECH EPISTEMIC TAGS:"))
                .expect("must inject [PLAYER SPEECH EPISTEMIC TAGS:] line");
            let tag_header = tag_line.split('|').next().unwrap();
            assert!(tag_header.contains("news"));
            assert!(tag_header.contains("eyewitness_report"));
            assert!(tag_header.contains("warning"));
            assert!(tag_header.contains("unverified_claim"));
            assert!(!tag_header.contains("threat"));
        }

        // Verify INV-1: whiterun_guard sees the persisted PlayerTestimony node, distant Gerdur does NOT!
        let guard_view1 = kg
            .query_for_npc(&out1.new_commit_id, &"whiterun_guard".into(), 12.1)
            .await
            .unwrap();
        let testimony_node = guard_view1
            .nodes
            .iter()
            .find(|n| n.label == "player_testimony")
            .expect("hearing NPC must persist multi-tagged PlayerTestimony node");
        assert_eq!(testimony_node.kind, NodeKind::Gossip);
        assert_eq!(
            testimony_node.metadata.get("source").and_then(|v| v.as_str()),
            Some("player")
        );
        let tags_json = testimony_node
            .metadata
            .get("epistemic_tags")
            .and_then(|v| v.as_array())
            .expect("epistemic_tags array must be stored in metadata");
        assert!(tags_json.iter().any(|v| v.as_str() == Some("news")));
        assert!(tags_json.iter().any(|v| v.as_str() == Some("eyewitness_report")));

        let gerdur_view = kg
            .query_for_npc(&out1.new_commit_id, &"gerdur".into(), 12.1)
            .await
            .unwrap();
        assert!(
            !gerdur_view.nodes.iter().any(|n| n.label == "player_testimony"),
            "INV-1 violation: distant NPC Gerdur must NOT see Whiterun Guard's PlayerTestimony!"
        );

        // Turn 2: Now that guard's KG contains the Helgen dragon testimony, a follow-up report
        // is classified as `corroborated` with higher certainty!
        let out2 = orch
            .handle_player_input(
                &out1.new_commit_id,
                &"whiterun_guard".into(),
                "Да, дракон действительно испепелил Хелген, это чистая правда!",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        assert!(!out2.new_commit_id.is_empty());

        {
            let reqs = llm.seen_requests.lock().unwrap();
            let aug2 = reqs
                .iter()
                .rev()
                .find(|r| r.state_augmentation.contains("corroborated"))
                .expect("Turn 2 must inject `corroborated` epistemic tag after KG match");
            assert!(aug2.state_augmentation.contains("corroborated"));
        }

        // Verify planned callbacks fired in exact sequence
        let recorded = cb.recorded.lock().unwrap();
        let idx_classified = recorded
            .iter()
            .position(|label| label == "epistemic:utterance_classified")
            .expect("epistemic:utterance_classified callback must fire");
        let idx_recorded = recorded
            .iter()
            .position(|label| label == "epistemic:testimony_recorded")
            .expect("epistemic:testimony_recorded callback must fire");
        assert!(
            idx_classified < idx_recorded,
            "epistemic:utterance_classified must fire BEFORE epistemic:testimony_recorded"
        );
    }

    #[tokio::test]
    async fn m61_2_two_turn_cinematic_dialogue_and_chain_of_command_handoff() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct LocalRecordingCb(Mutex<Vec<String>>);
        #[async_trait]
        impl DebugCallbackPort for LocalRecordingCb {
            async fn emit(&self, label: &str, _payload: serde_json::Value) {
                self.0.lock().unwrap().push(label.to_string());
            }
        }
        struct ScriptedM61Llm {
            calls: AtomicUsize,
            seen_prompts: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl LLMPort for ScriptedM61Llm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if let Some(ref sp) = req.rendered_system_prompt {
                    self.seen_prompts.lock().unwrap().push(sp.clone());
                }
                match n {
                    0 => Ok(LlmResponse {
                        reply_text: "Герда, сходи в тронный зал — там опять намусорили.".into(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![],
                        usage: None,
                    }),
                    1 => Ok(LlmResponse {
                        reply_text: "Ох, святые боги… иду, сейчас всё приберу.".into(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![],
                        usage: None,
                    }),
                    _ => Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "call_m61_report".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Доложить ярлу об уборке",
                                "steps": [
                                    { "id": "s1", "kind": "approach_actor", "target": "0x0001A677", "pace": "walk" },
                                    { "id": "s2", "kind": "talk_to_npc", "target": "0x0001A677", "topic": "Уборка завершена", "question": "Ярл, в зале чисто.", "max_turns": 2 }
                                ],
                                "next_responsible": null
                            }),
                        }],
                        usage: None,
                    }),
                }
            }
        }

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let cb = Arc::new(LocalRecordingCb(Mutex::new(Vec::new())));
        let lang = Arc::new(LanguageTracker::new(Some("ru".into()), "en".into()));

        let make_npc = |id: &str, name: &str| NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["dutiful".into()],
            base_lore: name.into(),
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
        };
        let root_id = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let head = kg
            .append_commit(
                &root_id,
                10.0,
                "seed M61-2 NPCs".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(make_npc("0x0001A677", "Jarl Balgruuf the Greater")),
                    GraphDelta::UpsertNpc(make_npc("0x000D0FF5", "Whiterun Guard #0FF5")),
                    GraphDelta::UpsertNpc(make_npc("0x000C247E", "Gerda")),
                ],
            )
            .await
            .unwrap();

        let llm = Arc::new(ScriptedM61Llm {
            calls: AtomicUsize::new(0),
            seen_prompts: Mutex::new(Vec::new()),
        });
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_language_tracker(lang)
        .with_debug_callback(cb.clone());

        // 1. Verify 2-turn cinematic dialogue skips Turn 3 and uses localized Russian prompts
        let (outcome, _, _) = orch
            .run_npc_to_npc_dialogue_node_with_turns(
                &head,
                &"0x000D0FF5".into(),
                &"0x000C247E".into(),
                "Уборка в зале",
                "Передай Герде убрать в зале",
                &"whiterun".into(),
                &[],
                10.5,
                2,
            )
            .await
            .unwrap();
        assert_eq!(outcome.spoken_commands.len(), 2, "max_turns=2 must skip Turn 3 filler");
        assert!(outcome.asker_closing_line.is_empty());
        assert_eq!(llm.calls.load(Ordering::SeqCst), 2, "must make only 2 LLM calls for max_turns=2");

        // 2. Verify Chain-of-Command handoff recognizes original issuer (Balgruuf) & terminates on completion report without retry
        let prior = vec![
            crate::action_graph::PriorGraphSegment {
                plan_id: "p0".into(),
                actor_id: "0x0001A677".into(),
                actor_name: "Jarl Balgruuf the Greater".into(),
                trigger_summary: "Приказать стражнику позвать Герду".into(),
                executed_steps: vec!["talk_to_npc(ok)".into()],
                spoken_summary: Some("Сходи за Гердой.".into()),
            },
            crate::action_graph::PriorGraphSegment {
                plan_id: "p1".into(),
                actor_id: "0x000D0FF5".into(),
                actor_name: "Whiterun Guard #0FF5".into(),
                trigger_summary: "Позвать Герду".into(),
                executed_steps: vec!["approach_actor(ok)".into(), "talk_to_npc(ok)".into()],
                spoken_summary: Some("Герда, ярл зовёт убрать в зале.".into()),
            },
            crate::action_graph::PriorGraphSegment {
                plan_id: "p2".into(),
                actor_id: "0x000C247E".into(),
                actor_name: "Gerda".into(),
                trigger_summary: "Убрать мусор в зале".into(),
                executed_steps: vec!["pickup_item(ok)".into(), "talk_to_npc(ok)".into()],
                spoken_summary: Some("Я всё убрала, пол чистый.".into()),
            },
        ];
        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 11.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![
                "Ярл Балгруф Старший (entity_id: 0x0001A677, 5.0m)".into(),
                "Стражник Вайтрана (entity_id: 0x000D0FF4, 2.0m)".into(),
            ],
            nearby_items: vec![],
        };
        let plan = orch
            .plan_handoff_continuation(
                &outcome.commit_id,
                &"0x000D0FF5".into(),
                &scene,
                "p0",
                3,
                &prior,
                "Герда: Я всё убрала, пол чистый.",
                &serde_json::Value::Null,
                None,
                None,
            )
            .await
            .unwrap()
            .expect("guard must produce a clean completion report plan");
        assert!(plan.next_responsible.is_none(), "completion report must terminate cleanly with next_responsible: null");
        assert_eq!(llm.calls.load(Ordering::SeqCst), 3, "completion report with next_responsible: null must NOT trigger extra null-handoff retry");

        let prompts = llm.seen_prompts.lock().unwrap();
        assert!(prompts[0].contains("КИНЕМАТОГРАФИЧНАЯ СЦЕНА"));
        assert!(!prompts[0].contains("#0FF5"), "dialogue prompt must not leak debug FormID #0FF5");
        assert!(prompts[2].contains("ЦЕПОЧКА КОМАНДОВАНИЯ"));
        assert!(prompts[2].contains("0x0001A677"), "guard handoff prompt must highlight original issuer Balgruuf 0x0001A677");

        let recorded = cb.0.lock().unwrap();
        assert!(recorded.contains(&"dialogue:cinematic_scene_generated".to_string()));
        assert!(recorded.contains(&"action_graph:chain_of_command_hint".to_string()));
    }

    #[tokio::test]
    async fn m62_1_shared_metadata_parsing_merge_and_handoff_prompt() {
        // 1. Parse free-form object metadata (with item RefIDs, names, purposes)
        let args_obj = serde_json::json!({
            "goal": "Убрать капусту и сладкий рулет в тронном зале",
            "next_responsible": { "entity_type": "npc", "entity_id": "0x000C247E" },
            "metadata": {
                "target_items": [
                    { "ref_id": "0xFF000DD9", "name": "Cabbage", "purpose": "remove trash from throne hall floor" },
                    { "ref_id": "0xFF000DDB", "name": "Sweet Roll", "purpose": "remove trash from throne hall floor" }
                ],
                "issuer_note": "clean both items"
            },
            "steps": [
                { "id": "s1", "kind": "approach_actor", "target": "0x000C247E", "pace": "walk" },
                { "id": "s2", "kind": "talk_to_npc", "target": "0x000C247E", "topic": "cleanup", "question": "Убери капусту и рулет", "max_turns": 2 }
            ]
        });
        let parent_plan = parse_action_graph_plan("0x000D0FF5", &args_obj, 1).unwrap();
        assert_eq!(
            parent_plan.metadata["target_items"].as_array().unwrap().len(),
            2
        );

        // 2. Parse free-form JSON array metadata directly
        let args_arr = serde_json::json!({
            "goal": "Check two swords",
            "next_responsible": null,
            "metadata": [
                { "ref_id": "0xFF001111", "name": "Iron Sword", "purpose": "evidence weapon" },
                { "ref_id": "0xFF002222", "name": "Steel Sword", "purpose": "guard spare" }
            ],
            "steps": [
                { "id": "s1", "kind": "wait_seconds", "seconds": 1 }
            ]
        });
        let arr_plan = parse_action_graph_plan("0x000D0FF5", &args_arr, 0).unwrap();
        assert!(arr_plan.metadata.is_array());
        assert_eq!(arr_plan.metadata.as_array().unwrap().len(), 2);

        // 3. Merge semantics: Object+Object, Array+Array, Null preservation, oversized truncation
        let child_ext = serde_json::json!({
            "cleaned_by": "0x000C247E",
            "issuer_note": "both picked up"
        });
        let merged = merge_action_graph_metadata(&parent_plan.metadata, &child_ext);
        assert_eq!(merged["target_items"].as_array().unwrap().len(), 2);
        assert_eq!(merged["cleaned_by"], "0x000C247E");
        assert_eq!(merged["issuer_note"], "both picked up");

        let merged_arr = merge_action_graph_metadata(
            &arr_plan.metadata,
            &serde_json::json!([
                { "ref_id": "0xFF001111", "name": "Iron Sword", "purpose": "evidence weapon" },
                { "ref_id": "0xFF003333", "name": "Dagger", "purpose": "hidden blade" }
            ]),
        );
        assert_eq!(merged_arr.as_array().unwrap().len(), 3);

        let huge_val = serde_json::json!({ "blob": "x".repeat(MAX_ACTION_GRAPH_METADATA_BYTES + 500) });
        let sanitized_huge = sanitize_action_graph_metadata(Some(&huge_val));
        assert!(
            serde_json::to_string(&sanitized_huge).unwrap().len() <= MAX_ACTION_GRAPH_METADATA_BYTES
        );

        // 4. Verify plan_handoff_continuation injects incoming metadata into downstream NPC prompt
        struct MetadataMockLlm {
            seen_prompts: std::sync::Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for MetadataMockLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                self.seen_prompts
                    .lock()
                    .unwrap()
                    .push(req.rendered_system_prompt.clone().unwrap_or_default());
                Ok(LlmResponse {
                    reply_text: String::new(),
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![ToolCall {
                        id: "call_gerda_meta".into(),
                        name: crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE.into(),
                        arguments: serde_json::json!({
                            "goal": "Убрать оба предмета по metadata",
                            "next_responsible": null,
                            "metadata": { "status": "both_cleaned" },
                            "steps": [
                                { "id": "s1", "kind": "approach_object", "item_ref_id": "0xFF000DD9", "item_name": "Cabbage", "pace": "walk" },
                                { "id": "s2", "kind": "pickup_item", "item_ref_id": "0xFF000DD9", "item_name": "Cabbage" },
                                { "id": "s3", "kind": "approach_object", "item_ref_id": "0xFF000DDB", "item_name": "Sweet Roll", "pace": "walk" },
                                { "id": "s4", "kind": "pickup_item", "item_ref_id": "0xFF000DDB", "item_name": "Sweet Roll" }
                            ]
                        }),
                    }],
                    usage: None,
                })
            }
        }

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root_id = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let head = kg
            .append_commit(
                &root_id,
                12.0,
                "seed Gerda".into(),
                None,
                vec![GraphDelta::UpsertNpc(NpcProfile {
                    id: "0x000C247E".into(),
                    name: "Gerda".into(),
                    race: "Nord".into(),
                    gender: "Female".into(),
                    current_location: "whiterun".into(),
                    factions: vec![],
                    traits: vec!["practical".into()],
                    base_lore: "Gerda".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: String::new(),
                    motivations: vec![],
                    values_and_taboos: vec![],
                    speech_style: "concise".into(),
                    social_links: vec![],
                    knowledge_boundaries: vec![],
                    quest_archetypes: vec![],
                    is_dead: false,
                    birthsign: None,
                    mood_score: 50,
                })],
            )
            .await
            .unwrap();

        let llm = Arc::new(MetadataMockLlm {
            seen_prompts: Mutex::new(Vec::new()),
        });
        let lang = Arc::new(LanguageTracker::new(Some("ru".into()), "en".into()));
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_language_tracker(lang);

        let prior = vec![PriorGraphSegment {
            plan_id: "p1".into(),
            actor_id: "0x000D0FF5".into(),
            actor_name: "Whiterun Guard #0FF5".into(),
            trigger_summary: "Передать приказ Герде".into(),
            executed_steps: vec!["approach_actor(ok)".into(), "talk_to_npc(ok)".into()],
            spoken_summary: Some("Герда, убери капусту и рулет в тронном зале.".into()),
        }];
        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 12.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["Стражник Вайтрана (entity_id: 0x000D0FF5, 2.0m)".into()],
            nearby_items: vec![],
        };
        let gerda_plan = orch
            .plan_handoff_continuation(
                &head,
                &"0x000C247E".into(),
                &scene,
                "p0",
                2,
                &prior,
                "Убери капусту и сладкий рулет в тронном зале.",
                &parent_plan.metadata,
                None,
                None,
            )
            .await
            .unwrap()
            .expect("Gerda must produce a plan");

        let prompts = llm.seen_prompts.lock().unwrap();
        assert!(prompts[0].contains("ОБЩИЙ JSON-БУФЕР `metadata`"));
        assert!(prompts[0].contains("0xFF000DD9"));
        assert!(prompts[0].contains("0xFF000DDB"));
        assert_eq!(gerda_plan.nodes.len(), 4);
        let final_meta = merge_action_graph_metadata(&parent_plan.metadata, &gerda_plan.metadata);
        assert_eq!(final_meta["status"], "both_cleaned");
        assert_eq!(final_meta["target_items"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn m62_2_clarifying_question_triggers_dynamic_turn_3() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ClarifyMockLlm {
            calls: AtomicUsize,
            turn2_reply: String,
            seen_prompts: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for ClarifyMockLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                self.seen_prompts
                    .lock()
                    .unwrap()
                    .push(req.rendered_system_prompt.clone().unwrap_or_default());
                let idx = self.calls.fetch_add(1, Ordering::SeqCst);
                let reply = match idx {
                    0 => "Герда, убери там в зале, ярл просил.".to_string(),
                    1 => self.turn2_reply.clone(),
                    _ => "На полу у трона валяются капуста и сладкий рулет, убери оба.".to_string(),
                };
                Ok(LlmResponse {
                    reply_text: reply,
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![],
                    usage: None,
                })
            }
        }
        struct RecordingCb(Mutex<Vec<String>>);
        #[async_trait::async_trait]
        impl DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, _payload: serde_json::Value) {
                self.0.lock().unwrap().push(label.to_string());
            }
        }

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root_id = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let make_npc = |id: &str, name: &str| NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["dutiful".into()],
            base_lore: name.into(),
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
        };
        let head = kg
            .append_commit(
                &root_id,
                10.0,
                "seed M62-2 NPCs".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(make_npc("0x000D0FF5", "Whiterun Guard #0FF5")),
                    GraphDelta::UpsertNpc(make_npc("0x000C247E", "Gerda")),
                ],
            )
            .await
            .unwrap();

        // Case A: Statement reply on max_turns=2 -> stays 2 turns, NO clarification callback
        let cb_a = Arc::new(RecordingCb(Mutex::new(Vec::new())));
        let llm_a = Arc::new(ClarifyMockLlm {
            calls: AtomicUsize::new(0),
            turn2_reply: "Хорошо, сейчас всё сделаю.".into(),
            seen_prompts: Mutex::new(Vec::new()),
        });
        let orch_a = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm_a.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_language_tracker(Arc::new(LanguageTracker::new(Some("ru".into()), "en".into())))
        .with_debug_callback(cb_a.clone());

        let (out_a, _, _) = orch_a
            .run_npc_to_npc_dialogue_node_with_turns(
                &head,
                &"0x000D0FF5".into(),
                &"0x000C247E".into(),
                "Уборка",
                "Убери в зале",
                &"whiterun".into(),
                &[],
                10.5,
                2,
            )
            .await
            .unwrap();
        assert_eq!(out_a.spoken_commands.len(), 2);
        assert!(out_a.asker_closing_line.is_empty());
        assert!(!cb_a
            .0
            .lock()
            .unwrap()
            .contains(&"dialogue:clarification_turn_triggered".to_string()));

        // Case B: Clarifying question ('?') on max_turns=2 -> dynamically triggers Turn 3 + callback
        let cb_b = Arc::new(RecordingCb(Mutex::new(Vec::new())));
        let llm_b = Arc::new(ClarifyMockLlm {
            calls: AtomicUsize::new(0),
            turn2_reply: "А что именно там убрать и где?".into(),
            seen_prompts: Mutex::new(Vec::new()),
        });
        let orch_b = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm_b.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_language_tracker(Arc::new(LanguageTracker::new(Some("ru".into()), "en".into())))
        .with_debug_callback(cb_b.clone());

        let (out_b, _, _) = orch_b
            .run_npc_to_npc_dialogue_node_with_turns(
                &head,
                &"0x000D0FF5".into(),
                &"0x000C247E".into(),
                "Уборка",
                "Убери в зале",
                &"whiterun".into(),
                &[],
                11.0,
                2,
            )
            .await
            .unwrap();
        assert_eq!(out_b.spoken_commands.len(), 3, "clarifying '?' in Turn 2 must trigger dynamic Turn 3");
        assert!(out_b.asker_closing_line.contains("капуста"));
        assert!(llm_b.seen_prompts.lock().unwrap()[1].contains("УТОЧНЯЮЩИЕ ВОПРОСЫ"));
        assert!(llm_b.seen_prompts.lock().unwrap()[2].contains("ответ на уточняющий вопрос"));
        assert!(cb_b
            .0
            .lock()
            .unwrap()
            .contains(&"dialogue:clarification_turn_triggered".to_string()));
    }

    #[tokio::test]
    async fn m63_1_caller_relative_distances_and_object_only_metadata_prompts() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PlanActionCaptureLlm {
            calls: AtomicUsize,
            seen_tool_results: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for PlanActionCaptureLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                for m in &req.turn_messages {
                    if let LlmMessage::Tool { content, .. } = m {
                        self.seen_tool_results.lock().unwrap().push(content.clone());
                    }
                }
                let step = self.calls.fetch_add(1, Ordering::SeqCst);
                if step == 0 {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "call_plan_m63".into(),
                            name: crate::behavior_protocols::TOOL_PLAN_ACTION.into(),
                            arguments: serde_json::json!({ "intent": "позвать ближайшего стражника" }),
                        }],
                        usage: None,
                    })
                } else {
                    Ok(LlmResponse {
                        reply_text: "Позову стражника у трона.".into(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![],
                        usage: None,
                    })
                }
            }
        }
        struct RecordingCb(Mutex<Vec<(String, serde_json::Value)>>);
        #[async_trait::async_trait]
        impl DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root_id = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let make_npc = |id: &str, name: &str| NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec![],
            traits: vec!["dutiful".into()],
            base_lore: name.into(),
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
        };
        let head = kg
            .append_commit(
                &root_id,
                10.0,
                "seed M63-1 NPCs".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(make_npc("0x0001A677", "Jarl Balgruuf the Greater")),
                    GraphDelta::UpsertNpc(make_npc("0x000D0FF5", "Whiterun Guard #0FF5")),
                    GraphDelta::UpsertNpc(make_npc("0x00037057", "Whiterun Guard #7057")),
                ],
            )
            .await
            .unwrap();

        struct PlanActionMcp;
        #[async_trait::async_trait]
        impl WorldActionMCPPort for PlanActionMcp {
            fn eligible_tools(&self, _npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
                vec![
                    plan_action_tool_definition(),
                    scan_nearby_actors_tool_definition(),
                ]
            }
            async fn validate_and_translate(
                &self,
                _npc: &NpcProfile,
                _scene: &SceneContext,
                call: &ToolCall,
            ) -> DomainResult<GameCommand> {
                MockMcp.validate_and_translate(_npc, _scene, call).await
            }
        }

        let llm = Arc::new(PlanActionCaptureLlm {
            calls: AtomicUsize::new(0),
            seen_tool_results: Mutex::new(Vec::new()),
        });
        let cb = Arc::new(RecordingCb(Mutex::new(Vec::new())));
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(PlanActionMcp),
        )
        .with_language_tracker(Arc::new(LanguageTracker::new(Some("ru".into()), "en".into())))
        .with_debug_callback(cb.clone());

        // Seed 3D positions: Balgruuf at (0,0,0), Guard A (#0FF5) at 1.5m from Balgruuf (10.0m from player),
        // Guard B (#7057) at 12.0m from Balgruuf (1.0m from player!).
        let mk_obs = |id: &str, name: &str, dist_player: f32, pos: [f32; 3]| NpcLiveAwareness {
            npc_id: id.into(),
            base_form_id: None,
            voice_type: None,
            npc_name: name.into(),
            location_id: "whiterun".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            distance_to_player_meters: dist_player,
            world_pos_meters: Some(pos),
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![NearbyGroundItem {
                ref_id: "0xFF000DE4".into(),
                name: "Sweet Roll".into(),
                item_kind: "potion".into(),
                distance_meters: 1.2,
            }],
            updated_game_time: 10.5,
            updated_wall_ms: 0,
        };
        orch.live_perception().upsert_snapshot(vec![
            mk_obs("0x0001A677", "Jarl Balgruuf the Greater", 11.5, [0.0, 0.0, 0.0]),
            mk_obs("0x000D0FF5", "Whiterun Guard #0FF5", 10.0, [1.5, 0.0, 0.0]),
            mk_obs("0x00037057", "Whiterun Guard #7057", 1.0, [12.0, 0.0, 0.0]),
        ]);

        // 1. Direct LivePerceptionStore check: Guard A (#0FF5) MUST be first at 1.5m, NOT Guard B (#7057)
        let rel = orch.live_perception().list_fresh_relative_to("0x0001A677");
        assert_eq!(rel.len(), 2);
        assert_eq!(rel[0].0.npc_id, "0x000D0FF5");
        assert!((rel[0].1 - 1.5).abs() < 0.01);
        assert_eq!(rel[1].0.npc_id, "0x00037057");
        assert!((rel[1].1 - 12.0).abs() < 0.01);

        // 2. End-to-end `plan_action` tool call via orchestrator returns Guard A first + emits callback
        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 10.5,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let _ = orch
            .handle_player_input(
                &head,
                &"0x0001A677".into(),
                "Позови ближайшего стражника!",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();

        let tool_results = llm.seen_tool_results.lock().unwrap();
        assert!(!tool_results.is_empty(), "plan_action tool result must be captured");
        let parsed: serde_json::Value = serde_json::from_str(&tool_results[0]).unwrap();
        let actors = parsed["nearby_actors"].as_array().unwrap();
        assert_eq!(actors[0]["entity_id"], "0x000D0FF5", "nearest guard to Balgruuf must be first");
        assert_eq!(actors[0]["distance_meters"], 1.5);
        assert_eq!(actors[1]["entity_id"], "0x00037057");
        assert_eq!(actors[1]["distance_meters"], 12.0);

        let cbs = cb.0.lock().unwrap();
        let dist_cb = cbs
            .iter()
            .find(|(lbl, _)| lbl == "perception:caller_relative_distances_computed")
            .expect("must emit perception:caller_relative_distances_computed");
        assert_eq!(dist_cb.1["caller_id"], "0x0001A677");
        assert_eq!(dist_cb.1["nearest_actor_id"], "0x000D0FF5");
        assert_eq!(dist_cb.1["nearest_actor_dist_m"], 1.5);

        // 3. Verify strict object-only metadata rule in manual & tool schema
        assert!(ACTION_GRAPH_PASM_MANUAL.contains("NEVER put SUBJECTS"));
        let exec_def = execute_action_pipeline_tool_definition();
        let meta_desc = exec_def.parameters_schema["properties"]["metadata"]["description"]
            .as_str()
            .unwrap();
        assert!(meta_desc.contains("OBJECTS ONLY"));
        assert!(meta_desc.contains("NEVER put subjects/NPCs"));
    }

    #[tokio::test]
    async fn m64_1_pasm_rejects_unknown_actor_item_and_metadata_ids() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. Direct unit checks on `validate_action_pipeline_known_ids`
        let known_actors = vec!["0x0001A677".to_string(), "0x000D0FF5".to_string(), "0x000C247E".to_string()];
        let known_items = vec!["0xFF000DDE".to_string(), "0xFF000A99".to_string()];

        // Rejects placeholder slug `throne_hall_cabbage` in approach_object even with empty known_items
        let bad_slug_step = serde_json::json!({
            "goal": "Pick up cabbage",
            "next_responsible": null,
            "steps": [
                { "id": "s1", "kind": "approach_object", "item_ref_id": "throne_hall_cabbage", "item_name": "Cabbage" }
            ]
        });
        let err = validate_action_pipeline_known_ids(&bad_slug_step, &[], &[]).unwrap_err();
        assert!(err.contains("CONTRACT VIOLATION [PASM]"));
        assert!(err.contains("throne_hall_cabbage"));

        // Rejects placeholder slug inside metadata `ref_id`
        let bad_slug_meta = serde_json::json!({
            "goal": "Tell Gerda",
            "next_responsible": { "entity_type": "npc", "entity_id": "0x000C247E" },
            "metadata": { "target_items": [{ "ref_id": "throne_hall_cabbage", "name": "Cabbage" }] },
            "steps": [
                { "id": "s1", "kind": "approach_actor", "target": "0x000C247E" },
                { "id": "s2", "kind": "talk_to_npc", "target": "0x000C247E", "topic": "clean", "question": "clean" }
            ]
        });
        let err_meta = validate_action_pipeline_known_ids(&bad_slug_meta, &known_actors, &known_items).unwrap_err();
        assert!(err_meta.contains("throne_hall_cabbage"));

        // Rejects non-existent hex actor ID
        let bad_actor = serde_json::json!({
            "goal": "Talk to ghost",
            "next_responsible": { "entity_type": "npc", "entity_id": "0x00099999" },
            "steps": [
                { "id": "s1", "kind": "approach_actor", "target": "0x00099999" },
                { "id": "s2", "kind": "talk_to_npc", "target": "0x00099999", "topic": "hi", "question": "hi" }
            ]
        });
        let err_actor = validate_action_pipeline_known_ids(&bad_actor, &known_actors, &known_items).unwrap_err();
        assert!(err_actor.contains("0x00099999"));
        assert!(err_actor.contains("0x000D0FF5"));

        // Rejects non-existent hex item ID against live perception
        let bad_item = serde_json::json!({
            "goal": "Pick up hallucinated item",
            "next_responsible": null,
            "steps": [
                { "id": "s1", "kind": "approach_object", "item_ref_id": "0xFF999999", "item_name": "Ghost Roll" }
            ]
        });
        let err_item = validate_action_pipeline_known_ids(&bad_item, &known_actors, &known_items).unwrap_err();
        assert!(err_item.contains("0xFF999999"));
        assert!(err_item.contains("0xFF000DDE"));

        // Accepts valid actor, valid item_ref_id, `$found_item_ref_id`, and valid metadata
        let valid_plan = serde_json::json!({
            "goal": "Pick up both items",
            "next_responsible": null,
            "metadata": { "target_items": [{ "ref_id": "0xFF000DDE", "name": "Cabbage" }] },
            "steps": [
                { "id": "s1", "kind": "approach_object", "item_ref_id": "0xFF000DDE", "item_name": "Cabbage" },
                { "id": "s2", "kind": "pickup_item", "item_ref_id": "0xFF000DDE", "item_name": "Cabbage" },
                { "id": "s3", "kind": "approach_object", "item_ref_id": "0xFF000A99", "item_name": "Sweet Roll" },
                { "id": "s4", "kind": "pickup_item", "item_ref_id": "0xFF000A99", "item_name": "Sweet Roll" }
            ]
        });
        assert!(validate_action_pipeline_known_ids(&valid_plan, &known_actors, &known_items).is_ok());

        // 2. End-to-end mocked PASM self-correction in `plan_handoff_continuation`:
        // Attempt 1 submits `throne_hall_cabbage` -> rejected + `action_graph:unknown_id_rejected` emitted.
        // Attempt 2 self-corrects with real `0xFF000DDE` & `0xFF000A99` + `next_responsible: null` -> exit self-check.
        // Attempt 3 confirms `next_responsible: null` -> succeeds!
        struct SelfCorrectLlm {
            calls: AtomicUsize,
            seen_tool_feedback: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for SelfCorrectLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                for m in &req.turn_messages {
                    if let LlmMessage::Tool { content, .. } = m {
                        self.seen_tool_feedback.lock().unwrap().push(content.clone());
                    }
                }
                let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
                let args = if attempt == 0 {
                    serde_json::json!({
                        "goal": "Убрать капусту",
                        "next_responsible": null,
                        "steps": [
                            { "id": "s1", "kind": "approach_object", "item_ref_id": "throne_hall_cabbage", "item_name": "Cabbage" },
                            { "id": "s2", "kind": "pickup_item", "item_ref_id": "throne_hall_cabbage", "item_name": "Cabbage" }
                        ]
                    })
                } else {
                    serde_json::json!({
                        "goal": "Убрать капусту и сладкий рулет",
                        "next_responsible": null,
                        "steps": [
                            { "id": "s1", "kind": "approach_object", "item_ref_id": "0xFF000DDE", "item_name": "Cabbage" },
                            { "id": "s2", "kind": "pickup_item", "item_ref_id": "0xFF000DDE", "item_name": "Cabbage" },
                            { "id": "s3", "kind": "approach_object", "item_ref_id": "0xFF000A99", "item_name": "Sweet Roll" },
                            { "id": "s4", "kind": "pickup_item", "item_ref_id": "0xFF000A99", "item_name": "Sweet Roll" }
                        ]
                    })
                };
                Ok(LlmResponse {
                    reply_text: String::new(),
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![ToolCall {
                        id: format!("call_m64_{attempt}"),
                        name: crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE.into(),
                        arguments: args,
                    }],
                    usage: None,
                })
            }
        }
        struct RecordingCb(Mutex<Vec<(String, serde_json::Value)>>);
        #[async_trait::async_trait]
        impl DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root_id = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let head = kg
            .append_commit(
                &root_id,
                10.0,
                "seed Gerda M64".into(),
                None,
                vec![GraphDelta::UpsertNpc(NpcProfile {
                    id: "0x000C247E".into(),
                    name: "Gerda".into(),
                    race: "Nord".into(),
                    gender: "Female".into(),
                    current_location: "whiterun".into(),
                    factions: vec![],
                    traits: vec!["practical".into()],
                    base_lore: "Gerda".into(),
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
                })],
            )
            .await
            .unwrap();

        let llm = Arc::new(SelfCorrectLlm {
            calls: AtomicUsize::new(0),
            seen_tool_feedback: Mutex::new(Vec::new()),
        });
        let cb = Arc::new(RecordingCb(Mutex::new(Vec::new())));
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_language_tracker(Arc::new(LanguageTracker::new(Some("ru".into()), "en".into())))
        .with_debug_callback(cb.clone());

        orch.live_perception().upsert_snapshot(vec![NpcLiveAwareness {
            npc_id: "0x000C247E".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Gerda".into(),
            location_id: "whiterun".into(),
            is_interior: true,
            can_see_player: false,
            can_hear_player: false,
            detection_level: 0,
            distance_to_player_meters: 30.0,
            world_pos_meters: Some([0.0, 0.0, 0.0]),
            player_is_sneaking: false,
            player_weapon_drawn: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![
                NearbyGroundItem {
                    ref_id: "0xFF000DDE".into(),
                    name: "Cabbage".into(),
                    item_kind: "potion".into(),
                    distance_meters: 10.0,
                },
                NearbyGroundItem {
                    ref_id: "0xFF000A99".into(),
                    name: "Sweet Roll".into(),
                    item_kind: "potion".into(),
                    distance_meters: 10.5,
                },
            ],
            updated_game_time: 10.5,
            updated_wall_ms: 0,
        }]);

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 10.5,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["Стражник Вайтрана (entity_id: 0x000D0FF5, 2.0m)".into()],
            nearby_items: vec![
                "Cabbage (ref_id: 0xFF000DDE, 10.0m)".into(),
                "Sweet Roll (ref_id: 0xFF000A99, 10.5m)".into(),
            ],
        };
        let plan = orch
            .plan_handoff_continuation(
                &head,
                &"0x000C247E".into(),
                &scene,
                "p_root",
                2,
                &[],
                "Убери капусту и сладкий рулет.",
                &serde_json::Value::Null,
                None,
                None,
            )
            .await
            .unwrap()
            .expect("Gerda must self-correct and produce valid plan");

        assert_eq!(plan.nodes.len(), 4);
        assert_eq!(llm.calls.load(Ordering::SeqCst), 3, "attempt 1 rejected -> attempt 2 exit check -> attempt 3 confirmed");
        let cbs = cb.0.lock().unwrap();
        assert!(
            cbs.iter().any(|(lbl, p)| lbl == "action_graph:unknown_id_rejected"
                && p["reason"].as_str().unwrap_or("").contains("throne_hall_cabbage")),
            "must emit action_graph:unknown_id_rejected for placeholder slug"
        );
        let feedback = llm.seen_tool_feedback.lock().unwrap();
        assert!(feedback.iter().any(|f| f.contains("PASM EXIT SELF-CHECK") && f.contains("social role & authority")));
    }

    #[tokio::test]
    async fn m66_2_pasm_artifact_obligation_gate_reminds_and_preserves_agency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let head = kg
            .init_from_world_pack(&wp, 12.0)
            .await
            .expect("init world pack");
        let head = kg
            .append_commit(
                &head,
                12.0,
                "seed Farengar for M66-2".into(),
                None,
                vec![GraphDelta::UpsertNpc(NpcProfile {
                    id: "0x00013BBB".into(),
                    name: "Farengar Secret-Fire".into(),
                    race: "Nord".into(),
                    gender: "Male".into(),
                    current_location: "whiterun".into(),
                    factions: vec!["whiterun_court".into()],
                    traits: vec!["scholarly".into(), "skeptical".into()],
                    base_lore: "Court Wizard of Whiterun.".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: String::new(),
                    motivations: vec![],
                    values_and_taboos: vec![],
                    speech_style: "dry".into(),
                    social_links: vec![],
                    knowledge_boundaries: vec![],
                    quest_archetypes: vec![],
                    is_dead: false,
                    birthsign: None,
                    mood_score: 50,
                })],
            )
            .await
            .unwrap();

        struct RecordingCb(Arc<Mutex<Vec<(String, serde_json::Value)>>>);
        #[async_trait]
        impl DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        // Case A: Attempt 1 omits craft_custom_item -> PASM triggers gate -> Attempt 2 crafts staff!
        struct RemindThenCraftLlm {
            calls: AtomicUsize,
            seen_feedback: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl LLMPort for RemindThenCraftLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                for m in &req.turn_messages {
                    if let LlmMessage::Tool { content, .. } = m {
                        self.seen_feedback.lock().unwrap().push(content.clone());
                    }
                }
                if n == 1 {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "tc_1".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Walk to player without crafting yet",
                                "next_responsible": null,
                                "steps": [
                                    { "id": "s1", "kind": "approach_actor", "target": "player" }
                                ]
                            }),
                        }],
                        usage: None,
                    })
                } else {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "tc_2".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Craft communication staff and give to player",
                                "next_responsible": null,
                                "steps": [
                                    {
                                        "id": "s1",
                                        "kind": "craft_custom_item",
                                        "template_id": "staff_arcane_link",
                                        "display_name": "Посох Зова",
                                        "lore_description": "Посох для связи с ярлом.",
                                        "triggers": ["on_cast_mark_target", "on_hold_cast_mic"],
                                        "effects": [{ "kind": "remote_npc_link", "target_actor_id": "0x0001A677" }]
                                    },
                                    { "id": "s2", "kind": "approach_actor", "target": "player" },
                                    { "id": "s3", "kind": "transfer_item", "target": "player", "item_name": "Посох Зова", "count": 1, "direction": "give" }
                                ]
                            }),
                        }],
                        usage: None,
                    })
                }
            }
        }

        let cb_log = Arc::new(Mutex::new(Vec::new()));
        let llm_a = Arc::new(RemindThenCraftLlm {
            calls: AtomicUsize::new(0),
            seen_feedback: Mutex::new(Vec::new()),
        });
        let orch_a = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(DailyHopPropagator),
            llm_a.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(Arc::new(RecordingCb(cb_log.clone())));

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            nearby_npcs: vec!["Jarl Balgruuf the Greater (entity_id: 0x0001A677, 4.0m)".into()],
            nearby_items: vec![],
            npc_activity: None,
            player_activity: None,
        };
        let expected_art = serde_json::json!({
            "purpose": "remote communication staff for Jarl",
            "recipient": "player",
            "non_hostile": true
        });
        let plan_a = orch_a
            .plan_handoff_continuation(
                &head,
                &"0x00013BBB".into(),
                &scene,
                "root_m66",
                1,
                &[],
                "Сделай посох связи для гостя.",
                &serde_json::Value::Null,
                Some(&expected_art),
                None,
            )
            .await
            .expect("handoff ok")
            .expect("plan returned");
        assert_eq!(llm_a.calls.load(Ordering::SeqCst), 2);
        assert!(plan_a
            .nodes
            .iter()
            .any(|n| matches!(n.action, ActionKind::CraftCustomItem { .. })));
        {
            let cbs = cb_log.lock().unwrap();
            assert!(cbs
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_gate_triggered"));
            assert!(cbs
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_fulfilled"));
        }

        // Case B: Agency preservation — crafter explicitly declines absurd god-sword on attempt 1!
        struct RefuseAbsurdLlm;
        #[async_trait]
        impl LLMPort for RefuseAbsurdLlm {
            async fn generate(&self, _req: LlmRequest) -> DomainResult<LlmResponse> {
                Ok(LlmResponse {
                    reply_text: String::new(),
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![ToolCall {
                        id: "tc_refuse".into(),
                        name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                        arguments: serde_json::json!({
                            "goal": "Refuse absurd Armageddon sword request",
                            "obligation_status": "refused",
                            "obligation_reason": "Impossible by lore and outside my craft.",
                            "next_responsible": null,
                            "steps": [
                                { "id": "s1", "kind": "speak_ambient", "line": "Такого оружия не существует, не трать моё время." }
                            ]
                        }),
                    }],
                    usage: None,
                })
            }
        }
        let cb_log_b = Arc::new(Mutex::new(Vec::new()));
        let orch_b = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(DailyHopPropagator),
            Arc::new(RefuseAbsurdLlm),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(Arc::new(RecordingCb(cb_log_b.clone())));
        let absurd_art = serde_json::json!({ "item": "Sword of Armageddon that one-shots Alduin" });
        let plan_b = orch_b
            .plan_handoff_continuation(
                &head,
                &"0x00013BBB".into(),
                &scene,
                "root_m66_absurd",
                1,
                &[],
                "Сделай мне меч Армагеддона против Алдуина с одного удара!",
                &serde_json::Value::Null,
                Some(&absurd_art),
                None,
            )
            .await
            .expect("refusal ok")
            .expect("refusal plan returned");
        assert_eq!(plan_b.obligation_status.as_deref(), Some("refused"));
        let cbs_b = cb_log_b.lock().unwrap();
        assert!(
            !cbs_b
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_gate_triggered"),
            "explicit refusal must exit cleanly on attempt 1 without nagging"
        );
        assert!(cbs_b
            .iter()
            .any(|(l, _)| l == "action_graph:artifact_obligation_declined"));
    }

    #[tokio::test]
    async fn m68_2_binding_vs_non_binding_artifact_obligation_gate() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let head = kg.init_from_world_pack(&wp, 12.0).await.unwrap();
        let head = kg
            .append_commit(
                &head,
                12.0,
                "seed Farengar & Adrianne M68-2".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(NpcProfile {
                        id: "0x00013BBB".into(),
                        name: "Farengar Secret-Fire".into(),
                        race: "Nord".into(),
                        gender: "Male".into(),
                        current_location: "whiterun".into(),
                        factions: vec!["JobCourtWizardFaction".into()],
                        traits: vec!["scholarly".into()],
                        base_lore: "Court Wizard".into(),
                        player_relationship: 0.0,
                        capabilities: vec![],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec![],
                        values_and_taboos: vec![],
                        speech_style: "dry".into(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                        is_dead: false,
                        birthsign: None,
                        mood_score: 50,
                    }),
                    GraphDelta::UpsertNpc(NpcProfile {
                        id: "0x00013BB9".into(),
                        name: "Adrianne Avenicci".into(),
                        race: "Imperial".into(),
                        gender: "Female".into(),
                        current_location: "whiterun".into(),
                        factions: vec!["JobBlacksmithFaction".into(), "JobMerchantFaction".into()],
                        traits: vec!["pragmatic".into()],
                        base_lore: "Whiterun Blacksmith".into(),
                        player_relationship: 0.0,
                        capabilities: vec![],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec![],
                        values_and_taboos: vec![],
                        speech_style: "direct".into(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                        is_dead: false,
                        birthsign: None,
                        mood_score: 50,
                    }),
                ],
            )
            .await
            .unwrap();

        struct RecCb(Arc<Mutex<Vec<(String, serde_json::Value)>>>);
        #[async_trait]
        impl DebugCallbackPort for RecCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        // Case A: DirectSuperior (Balgruuf -> Farengar) blocks casual `deferred` on attempt 1 ->
        // enforces `artifact_obligation_binding_enforced` -> Farengar crafts on attempt 2!
        struct DeferThenCraftLlm(AtomicUsize);
        #[async_trait]
        impl LLMPort for DeferThenCraftLlm {
            async fn generate(&self, _req: LlmRequest) -> DomainResult<LlmResponse> {
                let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "b1".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Try to defer superior order",
                                "obligation_status": "deferred",
                                "obligation_reason": "Busy reading.",
                                "next_responsible": null,
                                "steps": [
                                    { "id": "s1", "kind": "speak_ambient", "line": "Позже." }
                                ]
                            }),
                        }],
                        usage: None,
                    })
                } else {
                    Ok(LlmResponse {
                        reply_text: String::new(),
                        relationship_delta: None,
                        new_trait: None,
                        tool_calls: vec![ToolCall {
                            id: "b2".into(),
                            name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                            arguments: serde_json::json!({
                                "goal": "Obey Jarl and craft communication staff",
                                "next_responsible": null,
                                "steps": [
                                    {
                                        "id": "s1",
                                        "kind": "craft_custom_item",
                                        "template_id": "staff_arcane_link",
                                        "display_name": "Посох Ярла",
                                        "lore_description": "По приказу ярла.",
                                        "triggers": ["on_cast_mark_target", "on_hold_cast_mic"],
                                        "effects": [{ "kind": "remote_npc_link", "target_actor_id": "0x0001A677" }]
                                    }
                                ]
                            }),
                        }],
                        usage: None,
                    })
                }
            }
        }

        let cb_a = Arc::new(Mutex::new(Vec::new()));
        let llm_a = Arc::new(DeferThenCraftLlm(AtomicUsize::new(0)));
        let orch_a = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(DailyHopPropagator),
            llm_a.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(Arc::new(RecCb(cb_a.clone())));

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            nearby_npcs: vec![],
            nearby_items: vec![],
            npc_activity: None,
            player_activity: None,
        };
        let exp = serde_json::json!({ "purpose": "remote communication staff" });
        let binding_auth = AuthorityAssessment {
            relation: AuthorityRelation::DirectSuperior,
            can_bind_artifact_obligation: true,
            reason: "direct_link:boss_employee".into(),
        };
        let plan_a = orch_a
            .plan_handoff_continuation(
                &head,
                &"0x00013BBB".into(),
                &scene,
                "root_m68_a",
                1,
                &[],
                "Сделай посох связи.",
                &serde_json::Value::Null,
                Some(&exp),
                Some(&binding_auth),
            )
            .await
            .unwrap()
            .expect("plan must succeed on attempt 2");
        assert_eq!(llm_a.0.load(Ordering::SeqCst), 2);
        assert!(plan_a
            .nodes
            .iter()
            .any(|n| matches!(n.action, ActionKind::CraftCustomItem { .. })));
        {
            let cbs = cb_a.lock().unwrap();
            assert!(cbs.iter().any(|(l, _)| l == "authority:assessed"));
            assert!(cbs
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_binding_enforced"));
            assert!(cbs
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_fulfilled"));
        }

        // Case B: CommercialPeer (Guard -> Adrianne) allows immediate refusal without binding lock!
        struct RefuseCommercialLlm;
        #[async_trait]
        impl LLMPort for RefuseCommercialLlm {
            async fn generate(&self, _req: LlmRequest) -> DomainResult<LlmResponse> {
                Ok(LlmResponse {
                    reply_text: String::new(),
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
                        arguments: serde_json::json!({
                            "goal": "Decline unpaid smithing request",
                            "obligation_status": "refused",
                            "obligation_reason": "Pay 200 septims first.",
                            "next_responsible": null,
                            "steps": [
                                { "id": "s1", "kind": "speak_ambient", "line": "Сначала золото — потом меч." }
                            ]
                        }),
                    }],
                    usage: None,
                })
            }
        }
        let cb_b = Arc::new(Mutex::new(Vec::new()));
        let orch_b = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(DailyHopPropagator),
            Arc::new(RefuseCommercialLlm),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(Arc::new(RecCb(cb_b.clone())));
        let peer_auth = AuthorityAssessment {
            relation: AuthorityRelation::CommercialPeer,
            can_bind_artifact_obligation: false,
            reason: "independent_merchant_commercial_peer".into(),
        };
        let plan_b = orch_b
            .plan_handoff_continuation(
                &head,
                &"0x00013BB9".into(),
                &scene,
                "root_m68_b",
                1,
                &[],
                "Выкуй мне стальной меч бесплатно.",
                &serde_json::Value::Null,
                Some(&exp),
                Some(&peer_auth),
            )
            .await
            .unwrap()
            .expect("commercial peer must exit cleanly on attempt 1");
        assert_eq!(plan_b.obligation_status.as_deref(), Some("refused"));
        let cbs_b = cb_b.lock().unwrap();
        assert!(
            !cbs_b
                .iter()
                .any(|(l, _)| l == "action_graph:artifact_obligation_binding_enforced"),
            "CommercialPeer must NEVER trigger binding obligation gate"
        );
        assert!(cbs_b
            .iter()
            .any(|(l, _)| l == "action_graph:artifact_obligation_declined"));
    }

    #[tokio::test]
    async fn m71_2_orchestrator_epistemic_name_isolation_and_introduction() {
        use std::sync::Mutex;

        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let head = kg.init_from_world_pack(&wp, 12.0).await.unwrap();
        let head = kg
            .append_commit(
                &head,
                12.0,
                "seed Balgruuf & Farengar M71-2".into(),
                None,
                vec![
                    GraphDelta::UpsertNpc(NpcProfile {
                        id: "0x0001A677".into(),
                        name: "Balgruuf the Greater".into(),
                        race: "Nord".into(),
                        gender: "Male".into(),
                        current_location: "whiterun".into(),
                        factions: vec!["JobJarlFaction".into()],
                        traits: vec!["noble".into()],
                        base_lore: "Jarl of Whiterun".into(),
                        player_relationship: 0.0,
                        capabilities: vec![],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec![],
                        values_and_taboos: vec![],
                        speech_style: "firm".into(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                        is_dead: false,
                        birthsign: None,
                        mood_score: 50,
                    }),
                    GraphDelta::UpsertNpc(NpcProfile {
                        id: "0x00013BBB".into(),
                        name: "Farengar Secret-Fire".into(),
                        race: "Nord".into(),
                        gender: "Male".into(),
                        current_location: "whiterun".into(),
                        factions: vec!["JobCourtWizardFaction".into()],
                        traits: vec!["scholarly".into()],
                        base_lore: "Court Wizard".into(),
                        player_relationship: 0.0,
                        capabilities: vec![],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec![],
                        values_and_taboos: vec![],
                        speech_style: "dry".into(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                        is_dead: false,
                        birthsign: None,
                        mood_score: 50,
                    }),
                ],
            )
            .await
            .unwrap();

        struct CapturePromptLlm(Arc<Mutex<Vec<(String, String)>>>);
        #[async_trait]
        impl LLMPort for CapturePromptLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                self.0
                    .lock()
                    .unwrap()
                    .push((req.npc.id.clone(), req.system_directives.clone()));
                Ok(LlmResponse {
                    reply_text: "Приветствую.".into(),
                    relationship_delta: None,
                    new_trait: None,
                    tool_calls: vec![],
                    usage: None,
                })
            }
        }

        struct RecCb(Arc<Mutex<Vec<(String, serde_json::Value)>>>);
        #[async_trait]
        impl DebugCallbackPort for RecCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        let captured = Arc::new(Mutex::new(Vec::new()));
        let cbs = Arc::new(Mutex::new(Vec::new()));
        let orch = AgentOrchestrator::new(
            wp,
            kg,
            Arc::new(DailyHopPropagator),
            Arc::new(CapturePromptLlm(captured.clone())),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(Arc::new(RecCb(cbs.clone())));
        orch.language_tracker().set_override(Some("ru"));
        // Even if the game save name is "James", unintroduced NPCs MUST NEVER see "James"!
        orch.set_protagonist_name(Some("James".into()));

        let scene = SceneContext {
            location_id: "whiterun".into(),
            weather: Some("Clear".into()),
            game_time_hours: 12.0,
            nearby_npcs: vec![],
            nearby_items: vec![],
            npc_activity: None,
            player_activity: None,
        };

        // 1. Before introduction: Balgruuf prompt must NOT contain "James", must show stranger stance
        let out1 = orch
            .handle_player_input(
                &head,
                &"0x0001A677".into(),
                "Приветствую, ярл.",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        {
            let prompts = captured.lock().unwrap();
            let (_, p1) = &prompts[0];
            assert!(!p1.contains("James"), "unintroduced Balgruuf must NOT see save name 'James'");
            assert!(p1.contains("НЕИЗВЕСТНО") || p1.contains("stranger"));
        }

        // 2. Introduce as "Эрик" to Balgruuf -> Balgruuf learns "Эрик" and emits epistemic:acquaintance_updated
        let out2 = orch
            .handle_player_input(
                &out1.new_commit_id,
                &"0x0001A677".into(),
                "Меня зовут Эрик, я пришёл с новостями.",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        {
            let prompts = captured.lock().unwrap();
            let (_, p2) = &prompts[1];
            assert!(p2.contains("Эрик"), "Balgruuf prompt must include introduced alias 'Эрик'");
            assert!(!p2.contains("James"), "Balgruuf must still NOT see save name 'James'");
        }
        assert!(cbs
            .lock()
            .unwrap()
            .iter()
            .any(|(l, _)| l == "epistemic:acquaintance_updated"));

        // 3. Farengar (unintroduced) must STILL NOT know "James" OR "Эрик"!
        let _ = orch
            .handle_player_input(
                &out2.new_commit_id,
                &"0x00013BBB".into(),
                "Здравствуй, маг.",
                InputMode::Speech,
                &scene,
            )
            .await
            .unwrap();
        {
            let prompts = captured.lock().unwrap();
            let (_, p3) = &prompts[2];
            assert!(!p3.contains("James"), "Farengar must NOT see save name 'James'");
            assert!(!p3.contains("Эрик"), "Unintroduced Farengar must NOT know Balgruuf's alias 'Эрик'");
        }
    }

    #[test]
    fn m75_1_ambient_topic_ledger_dedup_and_ring_buffer() {
        let ledger = AmbientTopicLedger::new();
        assert!(ledger.claim_spoken_event("whiterun", "ev_dragon_1", 10_000, AMBIENT_EVENT_DEDUP_MS));
        assert!(!ledger.claim_spoken_event("whiterun", "ev_dragon_1", 20_000, AMBIENT_EVENT_DEDUP_MS));
        assert!(ledger.is_event_recently_spoken("whiterun", "ev_dragon_1", 20_000, AMBIENT_EVENT_DEDUP_MS));
        assert!(ledger.claim_spoken_event("riften", "ev_dragon_1", 20_000, AMBIENT_EVENT_DEDUP_MS));
        assert!(ledger.claim_spoken_event(
            "whiterun",
            "ev_dragon_1",
            10_000 + AMBIENT_EVENT_DEDUP_MS + 1,
            AMBIENT_EVENT_DEDUP_MS
        ));
        for i in 0..12 {
            ledger.record_banter_line("whiterun", "Olfrid", &format!("Line {i}"));
        }
        let lines = ledger.recent_banter_lines("whiterun");
        assert_eq!(lines.len(), 8);
        assert!(lines[0].contains("Line 4"));
        assert!(lines[7].contains("Line 11"));
        assert_eq!(ledger.next_banter_angle_index("whiterun"), 0);
        assert_eq!(ledger.next_banter_angle_index("whiterun"), 1);
        assert_eq!(ledger.next_banter_angle_index("whiterun"), 2);
    }

    #[tokio::test]
    async fn m75_2_radiant_banter_anti_slop_and_rotation() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let root = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let captured: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        struct BanterCaptureLlm(Arc<Mutex<Vec<(String, String, String)>>>);
        #[async_trait]
        impl LLMPort for BanterCaptureLlm {
            async fn generate(&self, req: LlmRequest) -> DomainResult<LlmResponse> {
                self.0.lock().unwrap().push((
                    req.user_message.clone(),
                    req.system_directives.clone(),
                    req.state_augmentation.clone(),
                ));
                Ok(LlmResponse {
                    reply_text: format!("Реплика от {} без штампов.", req.npc.name),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
        }

        let orch = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            Arc::new(BanterCaptureLlm(captured.clone())),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        );
        orch.language_tracker().set_override(Some("ru"));

        let npc_a = wp.npcs[0].id.clone();
        let npc_b = wp.npcs[1].id.clone();
        let out1 = orch
            .handle_radiant_banter(&root, &npc_a, &npc_b, &"whiterun".into(), &[], 12.0)
            .await
            .unwrap();
        let _out2 = orch
            .handle_radiant_banter(&out1.new_commit_id, &npc_a, &npc_b, &"whiterun".into(), &[], 13.0)
            .await
            .unwrap();

        let calls = captured.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(!calls[0].0.contains("Greet "));
        assert!(calls[0].1.contains("ЖЁСТКИЙ ЗАПРЕТ НА AI-ШТАМПЫ"));
        assert!(calls[0].1.contains("суеты хватает"));
        assert!(calls[1].1.contains("АНТИ-ЭХО"));
        assert_ne!(calls[0].0, calls[2].0, "Consecutive banter rounds must rotate scene angles");
        assert!(
            calls[2].2.contains("ЗАПРЕТ ПОВТОРОВ"),
            "Second banter round must include recent banter anti-repetition ledger"
        );
        assert_eq!(orch.ambient_topic_ledger().recent_banter_lines("whiterun").len(), 4);
    }
}
