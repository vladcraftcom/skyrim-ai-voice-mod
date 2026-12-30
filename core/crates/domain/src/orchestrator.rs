use crate::contract::execute_with_contract;
use crate::dialogue_fsm::{DialoguePhase, DialogueStateMachine};
use crate::error::{DomainError, DomainResult};
use crate::memory::{
    GatekeeperOutcome, MAX_TURN_RELATIONSHIP_DELTA, MemoryExtractionInput, MemoryExtractorPort,
    MemoryGatekeeper, RuleBasedMemoryExtractor,
};
use crate::model::{
    AclGrant, AclScope, CommitId, EntityId, GraphDelta, GraphNode, MemorySummary, NodeKind,
    NpcProfile, QuestDelivery, RelationshipDelta, RelationshipTier, SceneContext, SubgraphView,
    WorldEvent,
};
use crate::npc_session::NpcConversationStore;
use crate::perception::{LivePerceptionStore, NpcLiveAwareness};
use crate::ports::{
    DebugCallbackPort, KnowledgeGraphPort, LLMPort, LlmMessage, LlmRequest, LlmResponse,
    NoopDebugCallback, PropagationPolicyPort, SimulatedOutcome, SimulationPolicyPort, TTSPort,
    ToolCall, ToolDefinition, ToolKind, VisionPort, WorldActionMCPPort,
};
use crate::prompt_engine::{PromptTemplateBlock, PromptTemplateEngine};
use crate::protocol::{GameCommand, InputMode};
use crate::scheduler::{
    CallbackClockMode, CallbackGuards, NpcCallbackScheduler, ScheduleCallbackRequest,
    ScheduledCallback, current_wall_ms,
};
use crate::simulation::{DefaultWorldSimulationEngine, run_gossip_tick};
use crate::telemetry::{AiCostTracker, estimate_cost_usd};
use crate::token_budget::{
    TokenBudgetStore, compact_turn_messages, prune_tool_observation, trim_knowledge_nodes,
};
use crate::trace::{
    DialogueStepTrace, DialogueTraceKind, DialogueTraceRecord, DialogueTraceStore,
};
use crate::triggers::format_anomaly_tag;
use crate::world_pack::WorldPack;
use crate::worldview::{
    RawWorldviewJson, RuleBasedWorldviewSynthesizer, WorldviewOpinion, WorldviewSynthesisConfig,
    build_worldview_synthesis_prompt, find_undigested_events, is_generic_doom_filler,
    raw_worldview_to_opinion, worldview_opinion_to_deltas,
};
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
pub struct WorldviewSynthesisOutcome {
    pub new_commit_id: CommitId,
    pub opinions: Vec<WorldviewOpinion>,
    pub skipped_event_ids: Vec<EntityId>,
    pub commands: Vec<GameCommand>,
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

/// Execution speed lane for dual-speed LLM routing (M37-2, journal#687, #689).
/// - `Live`: 1-on-1 live NPC dialogue, MCP tool loop, public crowd channel, and group turns (fast/Realtime API).
/// - `Background`: Worldview opinion synthesis, radiant banter, proactive callbacks, memory scribe (standard API).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmLane {
    Live,
    Background,
}

impl LlmLane {
    pub fn as_str(self) -> &'static str {
        match self {
            LlmLane::Live => "live",
            LlmLane::Background => "background",
        }
    }
}

/// M75-1 (journal#1247, #1248): Default 15-minute cell-wide cooldown so at most ONE NPC per
/// settlement speaks aloud (`NpcSpeakAmbient`) about a given KG `WorldEvent`.
pub const AMBIENT_EVENT_DEDUP_MS: u64 = 15 * 60 * 1000;

const MAX_RECENT_BANTER_PER_LOCATION: usize = 8;

#[derive(Default)]
struct AmbientTopicState {
    spoken_events: HashMap<(String, String), u64>,
    recent_banter: HashMap<String, std::collections::VecDeque<String>>,
    angle_counters: HashMap<String, usize>,
}

/// Thread-safe cell-wide topic deduplication & banter diversity ledger (`M75-1`, `journal#1247`, `#1248`).
#[derive(Default)]
pub struct AmbientTopicLedger {
    state: RwLock<AmbientTopicState>,
}

impl AmbientTopicLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempts to claim the right to speak aloud about `event_id` in `location_id`.
    /// Returns `true` if nobody in `location_id` spoke aloud about `event_id` within `cooldown_ms`,
    /// or `false` if it was already spoken aloud recently (caller should stay silent).
    pub fn claim_spoken_event(
        &self,
        location_id: &str,
        event_id: &str,
        now_wall_ms: u64,
        cooldown_ms: u64,
    ) -> bool {
        let loc_key = location_id.trim().to_ascii_lowercase();
        let ev_key = event_id.trim().to_string();
        if loc_key.is_empty() || ev_key.is_empty() {
            return true;
        }
        let Ok(mut st) = self.state.write() else {
            return true;
        };
        let key = (loc_key, ev_key);
        if let Some(&prev_ms) = st.spoken_events.get(&key)
            && now_wall_ms.saturating_sub(prev_ms) < cooldown_ms
        {
            return false;
        }
        st.spoken_events.insert(key, now_wall_ms);
        true
    }

    /// Returns `true` if `event_id` was already spoken aloud in `location_id` within `cooldown_ms`.
    pub fn is_event_recently_spoken(
        &self,
        location_id: &str,
        event_id: &str,
        now_wall_ms: u64,
        cooldown_ms: u64,
    ) -> bool {
        let loc_key = location_id.trim().to_ascii_lowercase();
        let ev_key = event_id.trim().to_string();
        if loc_key.is_empty() || ev_key.is_empty() {
            return false;
        }
        self.state
            .read()
            .ok()
            .and_then(|st| st.spoken_events.get(&(loc_key, ev_key)).copied())
            .is_some_and(|prev_ms| now_wall_ms.saturating_sub(prev_ms) < cooldown_ms)
    }

    /// Appends a spoken banter line to the bounded per-location ring buffer (max 8 lines).
    pub fn record_banter_line(&self, location_id: &str, speaker: &str, text: &str) {
        let loc_key = location_id.trim().to_ascii_lowercase();
        let trimmed = text.trim();
        if loc_key.is_empty() || trimmed.is_empty() {
            return;
        }
        let excerpt: String = trimmed.chars().take(120).collect();
        let entry = format!("{}: {}", speaker.trim(), excerpt);
        if let Ok(mut st) = self.state.write() {
            let q = st.recent_banter.entry(loc_key).or_default();
            q.push_back(entry);
            while q.len() > MAX_RECENT_BANTER_PER_LOCATION {
                q.pop_front();
            }
        }
    }

    /// Returns recent spoken banter lines for `location_id` (oldest -> newest).
    pub fn recent_banter_lines(&self, location_id: &str) -> Vec<String> {
        let loc_key = location_id.trim().to_ascii_lowercase();
        self.state
            .read()
            .ok()
            .and_then(|st| st.recent_banter.get(&loc_key).map(|q| q.iter().cloned().collect()))
            .unwrap_or_default()
    }

    /// Returns and increments the rotating banter scene-angle counter for `location_id`.
    pub fn next_banter_angle_index(&self, location_id: &str) -> usize {
        let loc_key = location_id.trim().to_ascii_lowercase();
        if let Ok(mut st) = self.state.write() {
            let counter = st.angle_counters.entry(loc_key).or_insert(0);
            let idx = *counter;
            *counter = counter.wrapping_add(1);
            idx
        } else {
            0
        }
    }
}

pub struct AgentOrchestrator {
    world_pack: Arc<WorldPack>,
    kg: Arc<dyn KnowledgeGraphPort>,
    propagator: Arc<dyn PropagationPolicyPort>,
    simulator: Arc<dyn SimulationPolicyPort>,
    memory_extractor: Arc<dyn MemoryExtractorPort>,
    llm: Arc<dyn LLMPort>,
    /// M37-2 (journal#687, #689): Optional dedicated fast/Realtime LLM for interactive live
    /// dialogues & public crowd channel; falls back to `llm` when unset.
    live_llm: Option<Arc<dyn LLMPort>>,
    tts: Arc<dyn TTSPort>,
    mcp: Arc<dyn WorldActionMCPPort>,
    vision: Option<Arc<dyn VisionPort>>,
    debug_cb: Arc<dyn DebugCallbackPort>,
    live_perception: Arc<LivePerceptionStore>,
    dialogue_fsm: Arc<DialogueStateMachine>,
    callback_scheduler: Arc<NpcCallbackScheduler>,
    cost_tracker: Arc<AiCostTracker>,
    token_budget: Arc<TokenBudgetStore>,
    prompt_engine: Arc<PromptTemplateEngine>,
    dialogue_traces: Arc<DialogueTraceStore>,
    language_tracker: Arc<crate::language::LanguageTracker>,
    npc_sessions: Arc<NpcConversationStore>,
    protagonist_name: Arc<RwLock<Option<String>>>,
    /// M71-2 (journal#1132, #1134, #1208): Epistemic per-NPC & per-city acquaintance/alias store
    /// enforcing INV-1 (zero default save-name leak to unintroduced NPCs).
    acquaintance: Arc<crate::acquaintance::AcquaintanceStore>,
    /// M73-2 (journal#1223, #1225): Optional SQLite persistence port for `NpcAcquaintanceRecord`.
    acquaintance_persistence: Arc<RwLock<Option<Arc<dyn crate::acquaintance::AcquaintanceStorePort>>>>,
    /// M75-1 (journal#1247, #1248): Cell-wide ambient & banter topic deduplication ledger.
    ambient_topics: Arc<AmbientTopicLedger>,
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
        let initial_model = llm.active_model();
        Self {
            world_pack,
            kg,
            propagator,
            simulator: Arc::new(DefaultWorldSimulationEngine),
            memory_extractor: Arc::new(RuleBasedMemoryExtractor),
            llm,
            live_llm: None,
            tts,
            mcp,
            vision: None,
            debug_cb: Arc::new(NoopDebugCallback),
            live_perception: Arc::new(LivePerceptionStore::default()),
            dialogue_fsm: Arc::new(DialogueStateMachine::new()),
            callback_scheduler: Arc::new(NpcCallbackScheduler::default()),
            cost_tracker: Arc::new(AiCostTracker::new(initial_model)),
            token_budget: Arc::new(TokenBudgetStore::default()),
            prompt_engine: Arc::new(PromptTemplateEngine::default()),
            dialogue_traces: Arc::new(DialogueTraceStore::default()),
            language_tracker: Arc::new(crate::language::LanguageTracker::default()),
            npc_sessions: Arc::new(NpcConversationStore::default()),
            protagonist_name: Arc::new(RwLock::new(None)),
            acquaintance: Arc::new(crate::acquaintance::AcquaintanceStore::new()),
            acquaintance_persistence: Arc::new(RwLock::new(None)),
            ambient_topics: Arc::new(AmbientTopicLedger::new()),
            prewarm_cache: RwLock::new(HashMap::new()),
            summarize_every_turns: 4,
            turn_counters: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_simulator(mut self, simulator: Arc<dyn SimulationPolicyPort>) -> Self {
        self.simulator = simulator;
        self
    }

    pub fn with_npc_sessions(mut self, npc_sessions: Arc<NpcConversationStore>) -> Self {
        self.npc_sessions = npc_sessions;
        self
    }

    pub fn npc_sessions(&self) -> Arc<NpcConversationStore> {
        Arc::clone(&self.npc_sessions)
    }

    /// Resolves the active `VoiceProfile` for an NPC, prioritizing the live game's authentic
    /// `BGSVoiceType` from `live_perception` (e.g. `MaleYoungEager` for Courier, `FemaleCommander`
    /// for Adrianne Avenicci, `FemaleEvenToned` for Carlotta/Ahlam) over static/fallback profiles.
    pub fn resolve_live_voice_profile(&self, npc: &NpcProfile) -> crate::VoiceProfile {
        if let Some(vt) = self
            .live_perception
            .get_fresh(&npc.id)
            .and_then(|o| o.voice_type)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        {
            let gender = if vt.contains("female") {
                "Female".to_string()
            } else if vt.contains("male") {
                "Male".to_string()
            } else {
                npc.gender.clone()
            };
            let mut enriched = npc.clone();
            enriched.gender = gender.clone();
            enriched.voice_profile = Some(crate::VoiceProfile {
                voice_id: vt.clone(),
                race: npc.race.clone(),
                gender: gender.clone(),
                pitch: npc.voice_profile.as_ref().map(|p| p.pitch).unwrap_or(1.0),
                clone_reference_path: npc
                    .voice_profile
                    .as_ref()
                    .and_then(|p| p.clone_reference_path.clone()),
            });
            let mut vp = self.tts.resolve_voice_profile(&enriched);
            vp.voice_id = vt;
            vp.gender = gender;
            return vp;
        }
        self.tts.resolve_voice_profile(npc)
    }

    pub fn with_memory_extractor(mut self, extractor: Arc<dyn MemoryExtractorPort>) -> Self {
        self.memory_extractor = extractor;
        self
    }

    pub fn with_language_tracker(
        mut self,
        language_tracker: Arc<crate::language::LanguageTracker>,
    ) -> Self {
        self.language_tracker = language_tracker;
        self
    }

    pub fn language_tracker(&self) -> Arc<crate::language::LanguageTracker> {
        Arc::clone(&self.language_tracker)
    }

    /// M54-1 (journal#938): Sets the protagonist's real in-world character name from `SessionLoad`
    /// so NPCs never call them `"player"` or `"игрок"` in speech or NPC-to-NPC conversations.
    pub fn set_protagonist_name(&self, name: Option<String>) {
        if let Ok(mut guard) = self.protagonist_name.write() {
            *guard = name
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }

    /// Returns the protagonist's in-world character name (or `"this traveler"` fallback — NEVER `"player"` / `"игрок"`).
    pub fn protagonist_display_name(&self) -> String {
        self.protagonist_name
            .read()
            .ok()
            .and_then(|g| g.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "this traveler".to_string())
    }

    /// M71-2 (journal#1132, #1208, INV-1): Returns the epistemic store isolating per-NPC & per-city aliases.
    pub fn acquaintance_store(&self) -> Arc<crate::acquaintance::AcquaintanceStore> {
        Arc::clone(&self.acquaintance)
    }

    /// M75-1 (journal#1247, #1248): Returns the cell-wide ambient & banter topic deduplication ledger.
    pub fn ambient_topic_ledger(&self) -> Arc<AmbientTopicLedger> {
        Arc::clone(&self.ambient_topics)
    }

    /// M73-2 (journal#1223, #1225): Attaches durable persistence for `AcquaintanceStore` and
    /// immediately hydrates any previously saved records from SQLite.
    pub fn set_acquaintance_persistence(
        &self,
        port: Arc<dyn crate::acquaintance::AcquaintanceStorePort>,
    ) {
        if let Ok(records) = port.load_all_npc_acquaintances()
            && !records.is_empty()
        {
            self.acquaintance.hydrate_records(records);
        }
        if let Ok(mut guard) = self.acquaintance_persistence.write() {
            *guard = Some(port);
        }
    }

    /// M73-2: Persists one `NpcAcquaintanceRecord` if a persistence port is attached.
    async fn persist_acquaintance_record(&self, rec: &crate::acquaintance::NpcAcquaintanceRecord) {
        let port_opt = self
            .acquaintance_persistence
            .read()
            .ok()
            .and_then(|g| g.clone());
        if let Some(port) = port_opt
            && port.upsert_npc_acquaintance(rec).is_ok()
        {
            self.debug_cb
                .emit(
                    "acquaintance:persisted",
                    serde_json::json!({
                        "npc_id": rec.npc_id,
                        "known_alias": rec.known_alias,
                        "acquainted": rec.acquainted,
                        "rumor_aliases_count": rec.heard_rumor_aliases.len(),
                        "conflicting_aliases_count": rec.conflicting_aliases.len(),
                    }),
                )
                .await;
        }
    }

    /// M73-2 (journal#1222, #1223, #1225): Unified 3-tier epistemic introduction pipeline:
    /// 1. Records direct introduction & detects personal alias conflicts (`conflicting_aliases`).
    /// 2. Scans `LivePerceptionStore::list_fresh_relative_to` within `HEARING_RADIUS_METERS`
    ///    (`10.0m`) so nearby bystanders overhear the alias (`AliasSource::Overheard`, `Stranger`).
    /// 3. Applies `introduction_propagation_policy(SettlementTier, notoriety)`:
    ///    - `RemoteVillage` (or high-notoriety `Town`/`MajorCity`): emits local-only `MaxHops(0)`
    ///      `local_introduction` `WorldEvent` (zero inter-city spread).
    ///    - `MajorCity` nobody / `Wilderness`: emits ZERO city-wide events (`WitnessesOnly`).
    #[allow(clippy::too_many_arguments)]
    pub async fn process_protagonist_introduction(
        &self,
        primary_npc_id: &str,
        primary_npc_name: &str,
        alias: &str,
        location_id: &str,
        game_time: f64,
        commit_id_opt: Option<&CommitId>,
        protagonist_notoriety: f32,
        source_label: &str,
    ) -> Option<crate::acquaintance::NpcAcquaintanceRecord> {
        let rec = self.acquaintance.record_introduction(
            primary_npc_id,
            alias,
            location_id,
            crate::acquaintance::AliasSource::DirectIntroduction,
            game_time,
        )?;
        self.persist_acquaintance_record(&rec).await;
        self.debug_cb
            .emit(
                "epistemic:acquaintance_updated",
                serde_json::json!({
                    "npc_id": primary_npc_id,
                    "npc_name": primary_npc_name,
                    "alias": rec.known_alias,
                    "location_id": rec.location_id,
                    "source": source_label,
                }),
            )
            .await;

        if !rec.conflicting_aliases.is_empty() {
            self.debug_cb
                .emit(
                    "acquaintance:alias_conflict",
                    serde_json::json!({
                        "npc_id": primary_npc_id,
                        "new_alias": rec.known_alias,
                        "conflicting_aliases": rec.conflicting_aliases,
                        "location_id": rec.location_id,
                    }),
                )
                .await;
        }

        // Layer 1: Physical hearing-radius eavesdropping (<= HEARING_RADIUS_METERS = 10.0m).
        // Each unacquainted bystander within 10m records `AliasSource::Overheard` (keeping
        // `acquainted = false` / `Stranger`) AND receives a private Knowledge Graph node
        // (`AclScope::Npc(bystander)` + `EpistemicProvenance::HeardNearby`) explicitly marking
        // that they accidentally overheard the name in someone else's conversation and are NOT
        // personally acquainted with the protagonist.
        let is_ru = self
            .language_tracker
            .effective()
            .effective_code
            .eq_ignore_ascii_case("ru");
        let mut witnesses = vec![primary_npc_id.to_string()];
        let mut intro_kg_deltas: Vec<GraphDelta> = Vec::new();

        // Primary NPC KG fact: protagonist personally introduced themselves (`personally_acquainted = true`).
        if let Some(clean_alias) = rec.known_alias.as_deref() {
            let primary_node_id = format!(
                "direct_intro_{}_{}",
                primary_npc_id.trim().to_ascii_lowercase(),
                (game_time * 100.0) as i64
            );
            let mut primary_meta = HashMap::new();
            primary_meta.insert(
                "epistemic_source".into(),
                serde_json::json!("direct_introduction"),
            );
            primary_meta.insert("personally_acquainted".into(), serde_json::json!(true));
            primary_meta.insert("known_alias".into(), serde_json::json!(clean_alias));
            primary_meta.insert("location_id".into(), serde_json::json!(location_id));
            let (p_label, p_summary) = if is_ru {
                (
                    format!("Личное знакомство с путником: {clean_alias}"),
                    format!(
                        "Путник лично представился тебе в разговоре под именем «{clean_alias}». Вы знакомы лично."
                    ),
                )
            } else {
                (
                    format!("Personal introduction with traveler: {clean_alias}"),
                    format!(
                        "The traveler personally introduced themselves to you in conversation as \"{clean_alias}\". You are personally acquainted."
                    ),
                )
            };
            intro_kg_deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: primary_node_id.clone(),
                kind: NodeKind::PersonalFact,
                label: p_label,
                summary: p_summary,
                game_time,
                metadata: primary_meta,
            }));
            intro_kg_deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: primary_node_id,
                scope: AclScope::Npc(primary_npc_id.to_string()),
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(crate::model::EpistemicProvenance::SawFirsthand),
            }));
        }

        let nearby = self.live_perception.list_fresh_relative_to(primary_npc_id);
        for (actor, dist_m) in nearby {
            if actor.npc_id.eq_ignore_ascii_case(primary_npc_id)
                || actor.npc_id.eq_ignore_ascii_case("player")
            {
                continue;
            }
            let was_already_acquainted = self
                .acquaintance
                .get_for_npc(&actor.npc_id)
                .map(|r| r.acquainted)
                .unwrap_or(false);
            if dist_m <= crate::acquaintance::HEARING_RADIUS_METERS
                && let Some(clean_alias) = rec.known_alias.as_deref()
                && let Some(overheard_rec) = self.acquaintance.record_overheard_alias(
                    &actor.npc_id,
                    clean_alias,
                    location_id,
                    game_time,
                    Some(primary_npc_name),
                )
            {
                witnesses.push(actor.npc_id.clone());
                self.persist_acquaintance_record(&overheard_rec).await;
                if !was_already_acquainted && !overheard_rec.acquainted {
                    let node_id = format!(
                        "overheard_name_{}_{}",
                        actor.npc_id.trim().to_ascii_lowercase(),
                        (game_time * 100.0) as i64
                    );
                    let mut metadata = HashMap::new();
                    metadata.insert(
                        "epistemic_source".into(),
                        serde_json::json!("overheard_conversation"),
                    );
                    metadata.insert("personally_acquainted".into(), serde_json::json!(false));
                    metadata.insert("overheard_alias".into(), serde_json::json!(clean_alias));
                    metadata.insert("addressed_npc_id".into(), serde_json::json!(primary_npc_id));
                    metadata.insert(
                        "addressed_npc_name".into(),
                        serde_json::json!(primary_npc_name),
                    );
                    metadata.insert("distance_m".into(), serde_json::json!(dist_m));
                    metadata.insert("location_id".into(), serde_json::json!(location_id));

                    let (label, summary) = if is_ru {
                        (
                            format!("Случайно услышанное имя путника: {clean_alias}"),
                            format!(
                                "Случайно услышал(а) в чужом разговоре (на расстоянии {dist_m:.1} м), как незнакомый путник представился «{primary_npc_name}» под именем «{clean_alias}». Лично с этим путником не знаком(а)."
                            ),
                        )
                    } else {
                        (
                            format!("Accidentally overheard traveler's name: {clean_alias}"),
                            format!(
                                "Accidentally overheard in someone else's conversation ({dist_m:.1}m away) a stranger introduce themselves to {primary_npc_name} as \"{clean_alias}\". Not personally acquainted with this traveler."
                            ),
                        )
                    };

                    intro_kg_deltas.push(GraphDelta::UpsertNode(GraphNode {
                        id: node_id.clone(),
                        kind: NodeKind::PersonalFact,
                        label,
                        summary,
                        game_time,
                        metadata,
                    }));
                    intro_kg_deltas.push(GraphDelta::GrantAcl(AclGrant {
                        node_id,
                        scope: AclScope::Npc(actor.npc_id.clone()),
                        known_since_game_time: game_time,
                        certainty: 0.85,
                        distortion_note: Some(if is_ru {
                            "Услышано случайно в чужом разговоре (лично не знакомы)".into()
                        } else {
                            "Overheard accidentally in someone else's conversation (not personally acquainted)".into()
                        }),
                        provenance: Some(crate::model::EpistemicProvenance::HeardNearby {
                            muffled_by_wall: false,
                        }),
                    }));
                }
                self.debug_cb
                    .emit(
                        "acquaintance:eavesdropped",
                        serde_json::json!({
                            "speaker_npc_id": primary_npc_id,
                            "speaker_npc_name": primary_npc_name,
                            "bystander_npc_id": actor.npc_id,
                            "bystander_name": actor.npc_name,
                            "distance_m": dist_m,
                            "alias": clean_alias,
                            "location_id": location_id,
                            "kg_overheard_fact_recorded": !was_already_acquainted && !overheard_rec.acquainted,
                        }),
                    )
                    .await;
            }
        }

        let mut latest_head = commit_id_opt.cloned();
        if !intro_kg_deltas.is_empty()
            && let Some(parent) = latest_head.as_ref()
            && let Ok(next_head) = self
                .kg
                .append_commit(
                    parent,
                    game_time,
                    format!(
                        "Protagonist introduction ({}) with {} (+ overheard bystanders)",
                        rec.known_alias.as_deref().unwrap_or("?"),
                        primary_npc_name
                    ),
                    None,
                    intro_kg_deltas,
                )
                .await
        {
            latest_head = Some(next_head);
        }

        // Layer 2: SettlementTier gating (MaxHops(0) local talk vs WitnessesOnly).
        let tier = self
            .world_pack
            .locations
            .iter()
            .find(|l| l.id.eq_ignore_ascii_case(location_id))
            .map(|l| l.tier.clone())
            .unwrap_or(crate::model::SettlementTier::MajorCity);
        let radius = crate::acquaintance::introduction_propagation_policy(
            tier,
            protagonist_notoriety,
        );
        if radius == crate::model::PropagationRadius::MaxHops(0)
            && let Some(head) = latest_head.as_ref()
            && let Some(clean_alias) = rec.known_alias.as_deref()
        {
            let base_summary = if is_ru {
                format!("Новый путник представился как {clean_alias} в разговоре с {primary_npc_name}.")
            } else {
                format!("A traveler introduced themselves as {clean_alias} while speaking with {primary_npc_name}.")
            };
            let stamped = crate::acquaintance::stamp_local_alias_in_summary(
                &base_summary,
                Some(clean_alias),
                is_ru,
            );
            let ev = WorldEvent {
                id: format!(
                    "ev_intro_{}_{}",
                    location_id.to_ascii_lowercase(),
                    (game_time * 100.0) as i64
                ),
                event_kind: "local_introduction".to_string(),
                actor_id: "player".to_string(),
                location_id: location_id.to_string(),
                game_time,
                summary: stamped,
                significance: 0.25,
                perception_radius_meters: crate::acquaintance::HEARING_RADIUS_METERS,
                perception_channel: crate::model::PerceptionChannel::Hearing,
                propagation_radius: crate::model::PropagationRadius::MaxHops(0),
                reputation_delta: 0.0,
                witnesses,
                involved_factions: Vec::new(),
            };
            let _ = self.record_world_event(head, ev).await;
        }

        Some(rec)
    }

    /// M73-2 (journal#1133, #1223, INV-1): Scans BlastRadius rumor nodes visible to `npc_id`
    /// and hydrates distinct secondhand `RumoredAlias` entries without ever collapsing different
    /// aliases into one identity.
    pub async fn hydrate_rumored_aliases_from_knowledge(
        &self,
        npc_id: &str,
        knowledge: &SubgraphView,
        current_game_time: f64,
    ) {
        let grants_by_node: HashMap<&str, &AclGrant> = knowledge
            .grants
            .iter()
            .map(|g| (g.node_id.as_str(), g))
            .collect();

        for node in &knowledge.nodes {
            let Some(alias) =
                crate::acquaintance::extract_stamped_alias_from_summary(&node.summary)
            else {
                continue;
            };
            let Some(grant) = grants_by_node.get(node.id.as_str()) else {
                continue;
            };
            let (origin_location, hops) = match &grant.provenance {
                Some(crate::model::EpistemicProvenance::RumorViaRoad {
                    origin_location,
                    hops,
                    ..
                }) => (origin_location.clone(), *hops),
                Some(crate::model::EpistemicProvenance::RumorViaFaction { faction_id }) => {
                    let loc = node
                        .metadata
                        .get("origin_location")
                        .and_then(|v| v.as_str())
                        .or_else(|| node.metadata.get("location_id").and_then(|v| v.as_str()))
                        .unwrap_or(faction_id.as_str())
                        .to_string();
                    (loc, 1)
                }
                _ => continue,
            };

            let rumor = crate::acquaintance::RumoredAlias {
                alias: alias.clone(),
                origin_location: origin_location.clone(),
                event_id: node.id.clone(),
                hops,
                certainty: grant.certainty,
                heard_at_game_time: current_game_time,
            };
            if let Some(updated) = self.acquaintance.record_rumor_alias(npc_id, rumor) {
                self.persist_acquaintance_record(&updated).await;
                self.debug_cb
                    .emit(
                        "acquaintance:rumor_alias_heard",
                        serde_json::json!({
                            "npc_id": npc_id,
                            "alias": alias,
                            "origin_location": origin_location,
                            "event_id": node.id,
                            "hops": hops,
                            "certainty": grant.certainty,
                            "total_heard_aliases": updated.heard_rumor_aliases.len(),
                        }),
                    )
                    .await;
            }
        }
    }

    /// M71-2 (journal#1132, #1208, INV-1): Returns ONLY the alias known by `npc_id`, or a natural
    /// stranger label if unintroduced — NEVER leaks the save file's character name!
    pub fn protagonist_name_for_npc(&self, npc_id: &str) -> String {
        let is_ru = self
            .language_tracker
            .effective()
            .effective_code
            .eq_ignore_ascii_case("ru");
        self.acquaintance.protagonist_label_for_npc(npc_id, is_ru)
    }

    /// M71-2 (journal#1133, INV-1): Returns the protagonist alias known in `location_id` for
    /// local rumor propagation (or stranger label if never introduced there).
    pub fn protagonist_name_for_location(&self, location_id: &str) -> String {
        let is_ru = self
            .language_tracker
            .effective()
            .effective_code
            .eq_ignore_ascii_case("ru");
        self.acquaintance
            .protagonist_label_for_location(location_id, is_ru)
    }

    pub fn with_vision(mut self, vision: Arc<dyn VisionPort>) -> Self {
        self.vision = Some(vision);
        self
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }

    pub fn llm(&self) -> Arc<dyn LLMPort> {
        Arc::clone(&self.llm)
    }

    /// Strips stage directions/meta-IDs AND applies deterministic Tamriel localization glossary
    /// normalization (e.g. `Драгонсрич` / `Драгонсреач` / `Драгосрич` -> `Драконий Предел`)
    /// so every spoken line in player dialogue, NPC-to-NPC dialogue, banter, and callbacks uses
    /// canonical localized lore names before TTS synthesis and subtitles.
    fn sanitize_and_normalize_spoken(&self, raw: &str) -> String {
        let stripped = crate::strip_stage_directions(raw);
        let lang_code = self.language_tracker.effective().effective_code;
        crate::glossary::normalize_localized_text(&stripped, &lang_code).text
    }

    /// Configures a dedicated fast/Realtime LLM adapter for interactive live dialogues and
    /// public crowd replies (`LlmLane::Live`), while keeping `self.llm` for background cognition
    /// (`LlmLane::Background`), sharing the exact same per-NPC `NpcConversationStore` history (M37-2).
    pub fn with_live_llm(mut self, live_llm: Arc<dyn LLMPort>) -> Self {
        self.live_llm = Some(live_llm);
        self
    }

    /// Returns the active LLM for `LlmLane::Live` (or falls back to `self.llm`).
    pub fn live_llm(&self) -> Arc<dyn LLMPort> {
        self.live_llm
            .as_ref()
            .map(Arc::clone)
            .unwrap_or_else(|| Arc::clone(&self.llm))
    }

    fn llm_for_lane(&self, lane: LlmLane) -> &dyn LLMPort {
        match lane {
            LlmLane::Live => self
                .live_llm
                .as_deref()
                .unwrap_or_else(|| self.llm.as_ref()),
            LlmLane::Background => self.llm.as_ref(),
        }
    }

    pub fn with_live_perception(mut self, store: Arc<LivePerceptionStore>) -> Self {
        self.live_perception = store;
        self
    }

    pub fn live_perception(&self) -> Arc<LivePerceptionStore> {
        self.live_perception.clone()
    }

    pub fn dialogue_fsm(&self) -> Arc<DialogueStateMachine> {
        self.dialogue_fsm.clone()
    }

    pub fn callback_scheduler(&self) -> Arc<NpcCallbackScheduler> {
        self.callback_scheduler.clone()
    }

    pub fn cost_tracker(&self) -> Arc<AiCostTracker> {
        self.cost_tracker.clone()
    }

    pub fn token_budget(&self) -> Arc<TokenBudgetStore> {
        self.token_budget.clone()
    }

    pub fn prompt_engine(&self) -> Arc<PromptTemplateEngine> {
        self.prompt_engine.clone()
    }

    pub fn dialogue_traces(&self) -> Arc<DialogueTraceStore> {
        self.dialogue_traces.clone()
    }

    async fn record_trace(&self, record: DialogueTraceRecord) {
        self.debug_cb
            .emit(
                "dashboard:trace_recorded",
                serde_json::json!({
                    "id": record.id,
                    "npc_id": record.npc_id,
                    "npc_name": record.npc_name,
                    "kind": record.kind,
                    "commit_id": record.commit_id,
                    "active_node_count": record.active_node_ids.len(),
                    "prompt_blocks": record.prompt_blocks.len(),
                    "pasm_steps": record.pasm_steps.len(),
                    "reply_len": record.reply_text.len(),
                }),
            )
            .await;
        self.dialogue_traces.push(record);
    }

    /// Asynchronously synthesizes individualized subjective worldview opinions for `npc_id`
    /// over any undigested `WorldEvent`s visible in their ACL subgraph (journal#104, journal#187).
    ///
    /// Enforces:
    /// - `INV-4` death gating (dead NPC/player = 0 LLM calls, 0 ambient speech)
    /// - Idempotent `(npc_id, event_id)` deduplication (`worldview:skipped_already_digested`)
    /// - Zero-LLM calm/proximity gating for unaddressed ambient self-talk (`NpcSpeakAmbient`)
    pub async fn synthesize_worldview_for_npc(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        current_game_time: f64,
        config: &WorldviewSynthesisConfig,
    ) -> DomainResult<WorldviewSynthesisOutcome> {
        let npc = self
            .kg
            .get_npc(commit_id, npc_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
        self.guard_alive_for_ai(commit_id, &npc, "worldview_synthesis")
            .await?;

        let knowledge = self
            .kg
            .query_for_npc(commit_id, npc_id, current_game_time)
            .await?;
        let (undigested, skipped_event_ids) =
            find_undigested_events(&knowledge, config.max_events_per_tick);

        if !skipped_event_ids.is_empty() && undigested.is_empty() {
            self.debug_cb
                .emit(
                    "worldview:skipped_already_digested",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "event_ids": skipped_event_ids,
                    }),
                )
                .await;
            return Ok(WorldviewSynthesisOutcome {
                new_commit_id: commit_id.clone(),
                opinions: vec![],
                skipped_event_ids,
                commands: vec![],
            });
        }

        if undigested.is_empty() {
            return Ok(WorldviewSynthesisOutcome {
                new_commit_id: commit_id.clone(),
                opinions: vec![],
                skipped_event_ids,
                commands: vec![],
            });
        }

        let scene = SceneContext {
            location_id: npc.current_location.clone(),
            weather: None,
            game_time_hours: current_game_time,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let mut head = commit_id.clone();
        let mut opinions = Vec::new();
        let mut commands = Vec::new();

        let shared_history = self.npc_sessions.build_history_messages(&npc.id);
        let shared_conv_id = self
            .npc_sessions
            .get_thread(&npc.id)
            .map(|t| t.conversation_id);
        let shared_state_aug = if shared_history.is_empty() {
            String::new()
        } else {
            format!(
                "[UNIFIED NPC CONVERSATION CONTEXT]: You have {} prior conversation message(s) with the player in this thread. Factor what was just discussed into your internal opinion.",
                shared_history.len()
            )
        };

        for ev in undigested {
            let (sys_dir, user_msg) = build_worldview_synthesis_prompt(&npc, &ev);
            let model = self.llm_for_lane(LlmLane::Background).active_model();
            let lang_code = self.language_tracker.effective().effective_code;
            let lang_dir = self.language_tracker.prompt_directive();
            let glossary_hint = crate::glossary::prompt_glossary_snippet(&lang_code);
            let lean_wv_system = if glossary_hint.is_empty() {
                format!(
                    "You are forming an internal, subjective personal impression of a world event strictly from {}'s perspective. {}",
                    npc.name, lang_dir
                )
            } else {
                format!(
                    "You are forming an internal, subjective personal impression of a world event strictly from {}'s perspective. {} {}",
                    npc.name, lang_dir, glossary_hint
                )
            };
            self.debug_cb
                .emit(
                    "llm:lane_routed",
                    serde_json::json!({
                        "lane": LlmLane::Background.as_str(),
                        "npc_id": npc.id,
                        "model": model,
                        "shared_history_len": shared_history.len(),
                        "conversation_id": shared_conv_id,
                    }),
                )
                .await;
            let req = LlmRequest {
                npc: npc.clone(),
                knowledge: knowledge.clone(),
                scene: scene.clone(),
                user_message: user_msg.clone(),
                system_directives: sys_dir.clone(),
                available_tools: vec![],
                vision_context: None,
                history_messages: shared_history.clone(),
                turn_messages: vec![],
                state_augmentation: shared_state_aug.clone(),
                rendered_system_prompt: Some(lean_wv_system),
                conversation_id: shared_conv_id.clone(),
            };
            let (mut opinion, prompt_tokens, completion_tokens, estimated_usd) =
                match execute_with_contract::<RawWorldviewJson>(
                    self.llm.as_ref(),
                    req,
                    2,
                    Some(self.debug_cb.as_ref()),
                )
                .await
                {
                    Ok(exec) => {
                        if let Some(ref raw_thought) = exec.value.spoken_thought {
                            let t = raw_thought.trim();
                            if !t.is_empty()
                                && !t.eq_ignore_ascii_case("null")
                                && is_generic_doom_filler(t)
                            {
                                self.debug_cb
                                    .emit(
                                        "worldview:filler_suppressed",
                                        serde_json::json!({
                                            "npc_id": npc.id,
                                            "npc_name": npc.name,
                                            "event_id": ev.id,
                                            "suppressed_text": t,
                                        }),
                                    )
                                    .await;
                            }
                        }
                        (
                            raw_worldview_to_opinion(&npc, &ev, exec.value, current_game_time),
                            0,
                            0,
                            0.0,
                        )
                    }
                    Err(_) => (
                        RuleBasedWorldviewSynthesizer::synthesize(&npc, &ev, current_game_time),
                        0,
                        0,
                        0.0,
                    ),
                };
            // M26-2 (journal#527): Apply canonical Tamriel localization glossary & typo normalizer.
            let mut glossary_replacements = 0usize;
            let norm_stance = crate::glossary::normalize_localized_text(&opinion.stance_summary, &lang_code);
            glossary_replacements += norm_stance.replacements;
            opinion.stance_summary = norm_stance.text;
            if let Some(thought) = opinion.spoken_thought.take() {
                let norm = crate::glossary::normalize_localized_text(&thought, &lang_code);
                glossary_replacements += norm.replacements;
                opinion.spoken_thought = Some(norm.text);
            }
            if let Some(notice) = opinion.hud_memory_notice.take() {
                let norm = crate::glossary::normalize_localized_text(&notice, &lang_code);
                glossary_replacements += norm.replacements;
                opinion.hud_memory_notice = Some(norm.text);
            }
            if glossary_replacements > 0 {
                self.debug_cb
                    .emit(
                        "localization:glossary_applied",
                        serde_json::json!({
                            "source": "worldview_synthesizer",
                            "language": lang_code,
                            "npc_id": npc.id,
                            "event_id": opinion.event_id,
                            "replacements": glossary_replacements,
                        }),
                    )
                    .await;
            }
            let deltas = worldview_opinion_to_deltas(&opinion);
            head = self
                .kg
                .append_commit(
                    &head,
                    current_game_time,
                    format!("Worldview opinion by {} on {}", npc.name, ev.label),
                    None,
                    deltas,
                )
                .await?;

            self.debug_cb
                .emit(
                    "worldview:synthesized",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "npc_name": npc.name,
                        "event_id": opinion.event_id,
                        "sentiment": opinion.sentiment,
                        "stance_summary": opinion.stance_summary,
                        "spoken_thought": opinion.spoken_thought,
                    }),
                )
                .await;

            // Optional unaddressed ambient self-talk ("thoughts spoken aloud into the world", journal#187)
            let mut ambient_emitted = false;
            if let Some(ref thought) = opinion.spoken_thought {
                let mut suppress_reason: Option<String> = None;
                let mut deduplicated = false;
                if let Some(obs) = self.live_perception.get_fresh(&npc.id) {
                    if obs.npc_in_combat || obs.player_in_combat {
                        suppress_reason = Some("in_combat".into());
                    } else if obs.distance_to_player_meters > config.ambient_proximity_meters {
                        suppress_reason = Some(format!(
                            "player_too_far ({:.1}m > {:.1}m)",
                            obs.distance_to_player_meters, config.ambient_proximity_meters
                        ));
                    }
                }
                // M75-1 (journal#1247, #1248): Cell-wide deduplication — at most ONE NPC per
                // location speaks aloud about a given WorldEvent within AMBIENT_EVENT_DEDUP_MS
                // (15 min). Other NPCs still store their private worldview opinion silently!
                if suppress_reason.is_none()
                    && !self.ambient_topics.claim_spoken_event(
                        &npc.current_location,
                        &opinion.event_id,
                        current_wall_ms(),
                        AMBIENT_EVENT_DEDUP_MS,
                    )
                {
                    deduplicated = true;
                    suppress_reason = Some("cell_topic_already_spoken".into());
                }

                if let Some(reason) = suppress_reason {
                    if deduplicated {
                        self.debug_cb
                            .emit(
                                "ambient:monologue_deduplicated",
                                serde_json::json!({
                                    "npc_id": npc.id,
                                    "npc_name": npc.name,
                                    "location_id": npc.current_location,
                                    "event_id": opinion.event_id,
                                }),
                            )
                            .await;
                    }
                    self.debug_cb
                        .emit(
                            "ambient:monologue_suppressed",
                            serde_json::json!({
                                "npc_id": npc.id,
                                "npc_name": npc.name,
                                "event_id": opinion.event_id,
                                "reason": reason,
                            }),
                        )
                        .await;
                } else {
                    ambient_emitted = true;
                    let voice_profile = self.resolve_live_voice_profile(&npc);
                    let tts_res = self.tts.synthesize(thought, &voice_profile).await?;
                    let req_id = format!("req_amb_{}", Uuid::new_v4().simple());
                    self.debug_cb
                        .emit(
                            "ambient:monologue_emitted",
                            serde_json::json!({
                                "request_id": req_id,
                                "npc_id": npc.id,
                                "npc_name": npc.name,
                                "event_id": opinion.event_id,
                                "text": thought,
                                "spatial_3d": true,
                            }),
                        )
                        .await;
                    commands.push(GameCommand::NpcSpeakAmbient {
                        request_id: req_id,
                        npc_id: npc.id.clone(),
                        npc_name: npc.name.clone(),
                        text: thought.clone(),
                        audio_path: tts_res.audio_path,
                        duration_ms: tts_res.duration_ms,
                        voice_profile: Some(tts_res.voice_profile),
                        spatial_3d: true,
                        listener_npc_id: None,
                    });
                }
            }

            let trace_kind = if ambient_emitted {
                DialogueTraceKind::AmbientMonologue
            } else {
                DialogueTraceKind::WorldviewSynthesis
            };
            let reply_display = opinion
                .spoken_thought
                .clone()
                .unwrap_or_else(|| opinion.stance_summary.clone());
            self.record_trace(DialogueTraceRecord {
                id: format!("tr_{}", Uuid::new_v4().simple()),
                timestamp_ms: current_wall_ms(),
                commit_id: head.clone(),
                game_time: current_game_time,
                npc_id: npc.id.clone(),
                npc_name: npc.name.clone(),
                kind: trace_kind,
                input_text: format!("[Event: {}] {}", ev.label, ev.summary),
                reply_text: reply_display,
                rendered_system_prompt: format!("{sys_dir}\n\n{user_msg}"),
                prompt_blocks: vec![],
                pasm_steps: vec![],
                active_node_ids: vec![ev.id.clone(), npc.id.clone()],
                model,
                prompt_tokens,
                completion_tokens,
                estimated_usd,
            })
            .await;

            opinions.push(opinion);
        }

        Ok(WorldviewSynthesisOutcome {
            new_commit_id: head,
            opinions,
            skipped_event_ids,
            commands,
        })
    }

    /// Lazily synthesizes worldview opinions for living named NPCs located in `location_id`
    /// (called on `LocationEntered` or `/api/sim/worldview-tick`, journal#104).
    pub async fn synthesize_worldview_for_location(
        &self,
        commit_id: &CommitId,
        location_id: &str,
        current_game_time: f64,
        config: &WorldviewSynthesisConfig,
    ) -> DomainResult<WorldviewSynthesisOutcome> {
        let mut head = commit_id.clone();
        let mut all_opinions = Vec::new();
        let mut all_skipped = Vec::new();
        let mut all_commands = Vec::new();

        for npc in &self.world_pack.npcs {
            if npc.current_location != location_id {
                continue;
            }
            match self
                .synthesize_worldview_for_npc(&head, &npc.id, current_game_time, config)
                .await
            {
                Ok(out) => {
                    head = out.new_commit_id;
                    all_opinions.extend(out.opinions);
                    all_skipped.extend(out.skipped_event_ids);
                    all_commands.extend(out.commands);
                }
                Err(DomainError::ActionRejected(_)) | Err(DomainError::EntityNotFound(_)) => {
                    // Dead NPC / player (INV-4) or absent NPC: skip cleanly
                    continue;
                }
                Err(e) => return Err(e),
            }
        }

        Ok(WorldviewSynthesisOutcome {
            new_commit_id: head,
            opinions: all_opinions,
            skipped_event_ids: all_skipped,
            commands: all_commands,
        })
    }

    /// Updates or inserts a Prompt Studio template block (journal#166) and emits `prompt:block_updated`.
    pub async fn upsert_prompt_block(&self, block: PromptTemplateBlock) -> PromptTemplateBlock {
        let updated = self.prompt_engine.upsert_block(block);
        self.debug_cb
            .emit(
                "prompt:block_updated",
                serde_json::json!({
                    "id": updated.id,
                    "kind": updated.kind,
                    "scope": updated.scope,
                    "enabled": updated.enabled,
                    "priority": updated.priority,
                }),
            )
            .await;
        updated
    }

    /// Switches the active LLM model at runtime (journal#153) and emits `telemetry:model_switched`.
    pub async fn set_active_model(&self, model: String) -> DomainResult<String> {
        let old_model = self.llm.active_model();
        let new_model = self.llm.set_model(model)?;
        self.cost_tracker.set_active_model(new_model.clone());
        self.debug_cb
            .emit(
                "telemetry:model_switched",
                serde_json::json!({
                    "old_model": old_model,
                    "new_model": new_model,
                }),
            )
            .await;
        Ok(new_model)
    }

    /// Invokes `LLMPort::generate` on the Background lane (default for background helpers).
    async fn invoke_llm(&self, req: LlmRequest, npc_id: &str) -> DomainResult<LlmResponse> {
        self.invoke_llm_on_lane(LlmLane::Background, req, npc_id).await
    }

    /// Invokes `LLMPort::generate` on the requested `LlmLane` (`Live` vs `Background`),
    /// injects universal language directives, emits `llm:lane_routed`, records token usage
    /// in `AiCostTracker`, and emits `telemetry:usage_recorded` (journal#153, M37-2 #689).
    async fn invoke_llm_on_lane(
        &self,
        lane: LlmLane,
        mut req: LlmRequest,
        npc_id: &str,
    ) -> DomainResult<LlmResponse> {
        // M21-1: Universal language directive injection across ALL AgentOrchestrator LLM calls
        // (dialogue, PASM tool loop, radiant banter, worldview synthesis, ambient, proactive callbacks).
        let lang_dir = self.language_tracker.prompt_directive();
        if !req.system_directives.contains("LANGUAGE REQUIREMENT:") {
            if !req.system_directives.is_empty() {
                req.system_directives.push(' ');
            }
            req.system_directives.push_str(&lang_dir);
        }
        if let Some(ref mut rendered) = req.rendered_system_prompt
            && !rendered.contains("LANGUAGE REQUIREMENT:")
        {
            rendered.push_str("\n\n");
            rendered.push_str(&lang_dir);
        }
        let target_llm = self.llm_for_lane(lane);
        let model = target_llm.active_model();
        self.debug_cb
            .emit(
                "llm:lane_routed",
                serde_json::json!({
                    "lane": lane.as_str(),
                    "npc_id": npc_id,
                    "model": model,
                    "shared_history_len": req.history_messages.len(),
                    "conversation_id": req.conversation_id,
                }),
            )
            .await;
        let resp = target_llm.generate(req).await?;
        if let Some(usage) = resp.usage {
            let (delta_usd, snap) = self.cost_tracker.record_usage(&model, usage);
            self.debug_cb
                .emit(
                    "telemetry:usage_recorded",
                    serde_json::json!({
                        "npc_id": npc_id,
                        "model": model,
                        "prompt_tokens": usage.prompt_tokens,
                        "completion_tokens": usage.completion_tokens,
                        "total_tokens": usage.total_tokens,
                        "delta_usd": delta_usd,
                        "session_total_tokens": snap.total_tokens,
                        "session_estimated_usd": snap.estimated_usd,
                    }),
                )
                .await;
            if let Some(soft_cap) = self.token_budget.get().session_usd_soft_cap
                && snap.estimated_usd >= soft_cap
            {
                self.debug_cb
                    .emit(
                        "budget:soft_cap_reached",
                        serde_json::json!({
                            "npc_id": npc_id,
                            "model": model,
                            "session_estimated_usd": snap.estimated_usd,
                            "session_usd_soft_cap": soft_cap,
                            "session_total_tokens": snap.total_tokens,
                        }),
                    )
                    .await;
            }
        }
        Ok(resp)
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

    /// Returns the rumor propagation strategy of the wired [`PropagationPolicyPort`] (M32-2).
    pub fn rumor_propagation_mode(&self) -> crate::RumorPropagationMode {
        self.propagator.propagation_mode()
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
                provenance: Some(match event.perception_channel {
                    crate::PerceptionChannel::Hearing => crate::EpistemicProvenance::HeardNearby {
                        muffled_by_wall: false,
                    },
                    _ => crate::EpistemicProvenance::SawFirsthand,
                }),
            }));
        }

        // Tier-1 Zero-LLM deterministic relationship machinery (journal#159):
        // Living witnesses (INV-1, INV-4) automatically shift their directed relationship
        // toward `event.actor_id` on physical world events.
        let deterministic_delta: Option<f32> = match event.event_kind.as_str() {
            "combat_hit" => Some(-10.0),
            "theft" => Some(-12.0),
            "actor_death" | "actor_killed" | "murder" => Some(-25.0),
            "transfer_currency" | "gift_given" => Some(5.0),
            _ => None,
        };
        let mut world_rel_callbacks = Vec::new();
        if let Some(delta) = deterministic_delta {
            let target_id = if event.actor_id.trim().is_empty() {
                "player".to_string()
            } else {
                event.actor_id.clone()
            };
            for witness in &event.witnesses {
                if witness == &target_id {
                    continue;
                }
                // INV-4: dead witnesses do not update relationships.
                if let Ok(Some(w_npc)) = self.kg.get_npc(commit_id, witness).await
                    && w_npc.is_dead
                {
                    continue;
                }
                let old_score = self
                    .kg
                    .get_relationship(commit_id, witness, &target_id)
                    .await
                    .map(|e| e.score)
                    .unwrap_or(0.0);
                let new_score = (old_score + delta).clamp(-100.0, 100.0);
                deltas.push(GraphDelta::AdjustDirectedRelationship {
                    source_npc_id: witness.clone(),
                    target_id: target_id.clone(),
                    delta,
                    reason: event.summary.clone(),
                    game_time: event.game_time,
                });
                world_rel_callbacks.push((
                    witness.clone(),
                    target_id.clone(),
                    old_score,
                    new_score,
                    RelationshipTier::from_score(new_score),
                ));
            }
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

        for (source, target, old_score, new_score, tier) in world_rel_callbacks {
            self.debug_cb
                .emit(
                    "relationship:adjusted",
                    serde_json::json!({
                        "source": source,
                        "target": target,
                        "old_score": old_score,
                        "new_score": new_score,
                        "tier": tier.as_str(),
                        "clamped": false,
                        "via": "world_event",
                        "event_kind": event.event_kind,
                    }),
                )
                .await;
        }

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
                provenance: Some(crate::EpistemicProvenance::SawFirsthand),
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
                    provenance: Some(crate::EpistemicProvenance::CanonicalKnowledge),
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

        let spoken_a = crate::spoken_npc_name(&npc_a.name);
        let spoken_b = crate::spoken_npc_name(&npc_b.name);
        let active_lang = self.language_tracker.effective().effective_code;
        let is_ru = active_lang.eq_ignore_ascii_case("ru");
        let now_wall = current_wall_ms();
        let angle_idx = self.ambient_topics.next_banter_angle_index(location_id);
        let recent_banter = self.ambient_topics.recent_banter_lines(location_id);

        // M75-2 (journal#1247, #1248): Pick an organic, rotating conversation angle instead of
        // the robotic "Greet X casually" prompt that caused repetitive greetings & news recaps.
        let fresh_event_for_a: Option<(&str, &str)> = view_a
            .nodes
            .iter()
            .rev()
            .find(|n| {
                n.kind == NodeKind::Event
                    && !self.ambient_topics.is_event_recently_spoken(
                        location_id,
                        &n.id,
                        now_wall,
                        AMBIENT_EVENT_DEDUP_MS,
                    )
            })
            .map(|n| (n.id.as_str(), n.summary.as_str()));

        let gossip_prompt = if !shareable_gossip.is_empty() {
            let summaries: Vec<&str> = shareable_gossip
                .iter()
                .map(|(n, _)| n.summary.as_str())
                .collect();
            if is_ru {
                format!(
                    "Расскажи {} по секрету или с живой эмоцией: {}",
                    spoken_b,
                    summaries.join(" | ")
                )
            } else {
                format!(
                    "Share this with {} in a vivid, personal way: {}",
                    spoken_b,
                    summaries.join(" | ")
                )
            }
        } else if is_ru {
            match angle_idx % 5 {
                0 => format!(
                    "Брось {} короткую бытовую реплику прямо с середины мысли — о своей работе, усталости, ценах на рынке, погоде, сломанной вещи, прокисшем эле или долге в таверне. НЕ здоровайся и НЕ пересказывай городские новости.",
                    spoken_b
                ),
                1 => format!(
                    "Обратись к {} исходя из ваших личных отношений: уколи, подколи, предъяви мелкую претензию, попроси простое одолжение или поспорь по-житейски. Без дежурного «Добрый день».",
                    spoken_b
                ),
                2 => format!(
                    "Поделись с {} колким или ироничным наблюдением о ком-то из местных жителей, торговцев, стражников или странных нравах в этом месте — как настоящий живой человек, а не диктор новостей.",
                    spoken_b
                ),
                3 => format!(
                    "Скажи {} что-нибудь с сухим юмором, ворчанием или неожиданной бытовой мыслью (о еде, сне, начальстве, сапогах, соседях, планах на вечер). Начинай сразу с сути, без приветствия.",
                    spoken_b
                ),
                _ => {
                    if let Some((ev_id, ev_summary)) = fresh_event_for_a {
                        let _ = self.ambient_topics.claim_spoken_event(
                            location_id,
                            ev_id,
                            now_wall,
                            AMBIENT_EVENT_DEDUP_MS,
                        );
                        format!(
                            "Упомяни в разговоре с {} свежую новость ({}) — но через личный интерес (как это ударит по твоему кошельку, делам или семье), а не как глашатай.",
                            spoken_b, ev_summary
                        )
                    } else {
                        format!(
                            "Завяжи с {} короткий житейский разговор о деньгах, еде, семье, планах на вечер или раздражающей мелочи дня. Без приветствия и без сводки новостей.",
                            spoken_b
                        )
                    }
                }
            }
        } else {
            match angle_idx % 5 {
                0 => format!(
                    "Start mid-thought with {} about everyday craft, sore feet, market prices, bad ale, weather, or a petty work gripe. Do NOT open with a greeting or news recap.",
                    spoken_b
                ),
                1 => format!(
                    "Speak to {} based on your personal relationship: tease, needle, ask a small favor, or start a minor personal disagreement. Skip generic greetings.",
                    spoken_b
                ),
                2 => format!(
                    "Share a sharp, ironic local observation or personal gossip with {} about another local, merchant, or guard — never sound like a town crier.",
                    spoken_b
                ),
                3 => format!(
                    "Drop a dry-humored or grumbling everyday remark to {} about food, sleep, bosses, boots, neighbors, or evening plans. Jump straight in with no greeting.",
                    spoken_b
                ),
                _ => {
                    if let Some((ev_id, ev_summary)) = fresh_event_for_a {
                        let _ = self.ambient_topics.claim_spoken_event(
                            location_id,
                            ev_id,
                            now_wall,
                            AMBIENT_EVENT_DEDUP_MS,
                        );
                        format!(
                            "Bring up a fresh event ({}) to {} strictly through your own selfish/personal angle (wallet, family, daily hassle) — not like a news bulletin.",
                            ev_summary, spoken_b
                        )
                    } else {
                        format!(
                            "Start a brief, grounded everyday remark with {} about coin, dinner, family, or an annoying chore. No greeting, no news recap.",
                            spoken_b
                        )
                    }
                }
            }
        };

        // M14-1 + M75-2: Ground radiant banter in per-NPC ACL KG, directed relationship,
        // non-duplicate fresh events, and recent-banter anti-repetition ledger.
        let rel_a_to_b = self
            .kg
            .get_relationship(commit_id, npc_a_id, npc_b_id)
            .await
            .ok();
        let rel_b_to_a = self
            .kg
            .get_relationship(commit_id, npc_b_id, npc_a_id)
            .await
            .ok();
        let build_banter_context =
            |view: &SubgraphView,
             partner_name: &str,
             rel: Option<&crate::model::RelationshipEdge>|
             -> String {
                let mut lines = Vec::new();
                if let Some(edge) = rel {
                    let reasons = if edge.reasons.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " ({})",
                            edge.reasons
                                .iter()
                                .rev()
                                .take(2)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("; ")
                        )
                    };
                    lines.push(if is_ru {
                        format!(
                            "- Отношения с {partner_name}: {} (счёт {:.0}){reasons}",
                            edge.tier.as_str(),
                            edge.score
                        )
                    } else {
                        format!(
                            "- Relationship with {partner_name}: {} (score {:.0}){reasons}",
                            edge.tier.as_str(),
                            edge.score
                        )
                    });
                }
                let fresh_events: Vec<&str> = view
                    .nodes
                    .iter()
                    .filter(|n| {
                        n.kind == NodeKind::Event
                            && !self.ambient_topics.is_event_recently_spoken(
                                location_id,
                                &n.id,
                                now_wall,
                                AMBIENT_EVENT_DEDUP_MS,
                            )
                    })
                    .rev()
                    .take(1)
                    .map(|n| n.summary.as_str())
                    .collect();
                if !fresh_events.is_empty() {
                    lines.push(if is_ru {
                        format!("- Свежая ещё не обсуждённая новость: {}", fresh_events[0])
                    } else {
                        format!("- Fresh undiscussed event: {}", fresh_events[0])
                    });
                }
                if !recent_banter.is_empty() {
                    if is_ru {
                        lines.push(format!(
                            "- ЗАПРЕТ ПОВТОРОВ (уже звучало рядом — НЕ повторяй эти темы, образы и слова):\n  • {}",
                            recent_banter.join("\n  • ")
                        ));
                    } else {
                        lines.push(format!(
                            "- ANTI-REPETITION (already spoken nearby — DO NOT repeat these topics or phrases):\n  • {}",
                            recent_banter.join("\n  • ")
                        ));
                    }
                }
                if lines.is_empty() {
                    String::new()
                } else if is_ru {
                    format!("[КОНТЕКСТ ЖИВОГО РАЗГОВОРА NPC]\n{}", lines.join("\n"))
                } else {
                    format!("[RADIANT BANTER CONTEXT]\n{}", lines.join("\n"))
                }
            };
        let aug_a = build_banter_context(&view_a, &spoken_b, rel_a_to_b.as_ref());
        let aug_b = build_banter_context(&view_b, &spoken_a, rel_b_to_a.as_ref());

        let turn1_directives = if is_ru {
            format!(
                "1–2 коротких живых разговорных предложения (до 22 слов) в адрес {spoken_b} в локации {location_id}. \
                 Говори строго из своего возраста, ремесла и характера (ребёнок говорит как ребёнок, торговец о деньгах и клиентах, кузнец о деле, стражник как уставший человек на смене). \
                 ЖЁСТКИЙ ЗАПРЕТ НА AI-ШТАМПЫ: НИКОГДА не начинай с «Добрый день», «Здрав будь», «Приветствую», «Хм.», «Эх.». \
                 НИКОГДА не используй избитые фразы «суеты хватает», «без лишней болтовни», «на вес золота», «покоя не видать», «не до скуки», «это уже не слухи, а беда», «как на пороховой бочке». \
                 Если собеседник безымянный стражник, обращайся естественно («стражник», «приятель», без цифр и ID). Никаких *действий в звёздочках* и игровых терминов."
            )
        } else {
            format!(
                "1-2 short, vivid spoken sentences (max 22 words) to {spoken_b} in {location_id}. \
                 Speak strictly from your actual age, trade, and temperament (a child sounds like a child, a smith like a smith, a tired guard like a real guard). \
                 STRICT ANTI-SLOP BAN: NEVER open with 'Good day', 'Greetings', 'Hmm', 'Hmph', or 'Ah'. \
                 NEVER use clichés like 'no rest for the wicked', 'worth its weight in gold', 'enough commotion already', 'without idle chatter', or 'that's no rumor, it's trouble'. \
                 Address unnamed guards naturally by role only (never numbers/IDs). Zero *stage directions*, zero meta/game words."
            )
        };

        // Turn 1: NPC A speaks to NPC B
        let resp_a = self
            .invoke_llm(
                LlmRequest {
                    npc: npc_a.clone(),
                    knowledge: view_a.clone(),
                    scene: scene.clone(),
                    user_message: gossip_prompt,
                    system_directives: turn1_directives,
                    available_tools: vec![],
                    vision_context: None,
                    history_messages: vec![],
                    turn_messages: vec![],
                    state_augmentation: aug_a,
                    rendered_system_prompt: None,
                    conversation_id: self
                        .npc_sessions
                        .get_thread(&npc_a.id)
                        .map(|t| t.conversation_id),
                },
                &npc_a.id,
            )
            .await?;
        let line_a = self.sanitize_and_normalize_spoken(&resp_a.reply_text);

        let turn2_user_msg = if is_ru {
            format!("{spoken_a} говорит тебе: «{line_a}»")
        } else {
            format!("{spoken_a} says to you: \"{line_a}\"")
        };
        let turn2_directives = if is_ru {
            format!(
                "1–2 коротких живых разговорных предложения (до 22 слов) в ответ {spoken_a} в локации {location_id}. \
                 ЖЁСТКОЕ ПРАВИЛО АНТИ-ЭХО: НИКОГДА не повторяй начало или формулировки реплики {spoken_a} и не поддакивай вежливо — возрази, подколи, буркни, отшутись, задай колкий вопрос или переведи разговор на свою заботу. \
                 ЗАПРЕТ НА ШТАМПЫ: никаких «Добрый день», «Верно говоришь», «суеты хватает», «без лишней болтовни», «на вес золота», «покоя не видать», «тишина сейчас...». \
                 Говори строго по своему возрасту и ремеслу, без *действий в звёздочках* и без цифр/ID."
            )
        } else {
            format!(
                "1-2 short, sharp spoken sentences (max 22 words) replying to {spoken_a} in {location_id}. \
                 STRICT ANTI-ECHO RULE: NEVER mirror {spoken_a}'s opening words or politely agree — disagree, tease, grumble, deflect, crack a dry joke, or pivot to your own concern. \
                 ANTI-SLOP BAN: never say 'Good day', 'True enough', 'worth its weight in gold', 'enough commotion', or 'without idle chatter'. \
                 Stay true to your age/trade, zero *stage directions*, zero numeric IDs."
            )
        };

        // Turn 2: NPC B replies to NPC A
        let resp_b = self
            .invoke_llm(
                LlmRequest {
                    npc: npc_b.clone(),
                    knowledge: view_b.clone(),
                    scene: scene.clone(),
                    user_message: turn2_user_msg,
                    system_directives: turn2_directives,
                    available_tools: vec![],
                    vision_context: None,
                    history_messages: vec![],
                    turn_messages: vec![],
                    state_augmentation: aug_b,
                    rendered_system_prompt: None,
                    conversation_id: self
                        .npc_sessions
                        .get_thread(&npc_b.id)
                        .map(|t| t.conversation_id),
                },
                &npc_b.id,
            )
            .await?;
        let line_b_clean = self.sanitize_and_normalize_spoken(&resp_b.reply_text);
        self.ambient_topics
            .record_banter_line(location_id, &spoken_a, &line_a);
        self.ambient_topics
            .record_banter_line(location_id, &spoken_b, &line_b_clean);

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
                    provenance: Some(crate::EpistemicProvenance::OverheardBanter {
                        speaker_name: npc_a.name.clone(),
                        location_id: location_id.to_string(),
                    }),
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
        let mut proposals = self.memory_extractor.extract(&scribe_input).await?;
        // NPC-to-NPC banter NEVER involves the player speaking: strip any player-targeted
        // relationship shifts or fake "player said" personal facts so banter never tanks
        // `player_relationship` (e.g. Jarl Balgruuf dropping to -36 from guard small talk).
        proposals.retain(|p| match p {
            crate::MemoryProposal::RelationshipShift { .. } => false,
            crate::MemoryProposal::PersonalFact { subject_id, .. } => {
                !subject_id
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case("player"))
            }
            _ => true,
        });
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

        let line_b = self.sanitize_and_normalize_spoken(&resp_b.reply_text);
        let prof_a = self.resolve_live_voice_profile(&npc_a);
        let prof_b = self.resolve_live_voice_profile(&npc_b);
        let tts_a = self.tts.synthesize(&line_a, &prof_a).await?;
        let tts_b = self.tts.synthesize(&line_b, &prof_b).await?;

        let commands = vec![
            GameCommand::NpcSpeak {
                npc_id: npc_a_id.clone(),
                text: line_a.clone(),
                audio_path: tts_a.audio_path,
                duration_ms: tts_a.duration_ms,
                voice_profile: Some(tts_a.voice_profile),
                listener_npc_id: Some(npc_b_id.clone()),
            },
            GameCommand::NpcSpeak {
                npc_id: npc_b_id.clone(),
                text: line_b.clone(),
                audio_path: tts_b.audio_path,
                duration_ms: tts_b.duration_ms,
                voice_profile: Some(tts_b.voice_profile),
                listener_npc_id: Some(npc_a_id.clone()),
            },
        ];

        let trace_model = self.llm.active_model();
        let (pt_a, ct_a, usd_a) = resp_a
            .usage
            .as_ref()
            .map(|u| (u.prompt_tokens, u.completion_tokens, estimate_cost_usd(&trace_model, u)))
            .unwrap_or((0, 0, 0.0));
        self.record_trace(DialogueTraceRecord {
            id: format!("tr_{}", Uuid::new_v4().simple()),
            timestamp_ms: current_wall_ms(),
            commit_id: next_commit.clone(),
            game_time: current_game_time,
            npc_id: npc_a.id.clone(),
            npc_name: npc_a.name.clone(),
            kind: DialogueTraceKind::RadiantBanter,
            input_text: format!("Radiant banter -> {} @ {}", npc_b.name, location_id),
            reply_text: resp_a.reply_text.clone(),
            rendered_system_prompt: format!(
                "Short 1-2 sentence radiant banter with {} in {}.",
                npc_b.name, location_id
            ),
            prompt_blocks: vec![],
            pasm_steps: vec![],
            active_node_ids: view_a.nodes.iter().map(|n| n.id.clone()).collect(),
            model: trace_model.clone(),
            prompt_tokens: pt_a,
            completion_tokens: ct_a,
            estimated_usd: usd_a,
        })
        .await;
        let (pt_b, ct_b, usd_b) = resp_b
            .usage
            .as_ref()
            .map(|u| (u.prompt_tokens, u.completion_tokens, estimate_cost_usd(&trace_model, u)))
            .unwrap_or((0, 0, 0.0));
        self.record_trace(DialogueTraceRecord {
            id: format!("tr_{}", Uuid::new_v4().simple()),
            timestamp_ms: current_wall_ms(),
            commit_id: next_commit.clone(),
            game_time: current_game_time,
            npc_id: npc_b.id.clone(),
            npc_name: npc_b.name.clone(),
            kind: DialogueTraceKind::RadiantBanter,
            input_text: format!("{} says: \"{}\"", npc_a.name, resp_a.reply_text),
            reply_text: resp_b.reply_text.clone(),
            rendered_system_prompt: format!(
                "Short 1-2 sentence radiant banter reply to {} in {}.",
                npc_a.name, location_id
            ),
            prompt_blocks: vec![],
            pasm_steps: vec![],
            active_node_ids: view_b.nodes.iter().map(|n| n.id.clone()).collect(),
            model: trace_model,
            prompt_tokens: pt_b,
            completion_tokens: ct_b,
            estimated_usd: usd_b,
        })
        .await;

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

    /// M50-4 (journal#891, journal#892, journal#893): Game-agnostic targeted NPC-to-NPC
    /// social claim verification dialogue.
    ///
    /// Executed by the standalone behavioral-primitives layer after the game adapter
    /// physically walks `asker_id` over to `target_id` (`GameCommand::ApproachActor`):
    /// - Turn 1 (`asker` -> `target`): Asker asks the concrete claim question aloud in-character.
    /// - Turn 2 (`target` -> `asker`, with MCP tools): Target consults their own fresh per-NPC KG
    ///   and living persona, replies aloud, AND may invoke real follow-up MCP tools (e.g.,
    ///   `adjust_relationship` on the player or `report_crime`).
    /// - Turn 3 (`asker` closing): Brief 1-sentence natural reaction from Asker.
    /// - Commits the verified outcome as a `[FACT]` KG node visible ONLY to physical witnesses
    ///   (`asker_id`, `target_id`, and `witnesses`), preserving strict `INV-1` anti-hivemind.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_npc_verification_dialogue(
        &self,
        commit_id: &CommitId,
        asker_id: &EntityId,
        target_id: &EntityId,
        request: &crate::behavior_protocols::SocialVerificationRequest,
        location_id: &EntityId,
        witnesses: &[EntityId],
        current_game_time: f64,
    ) -> DomainResult<crate::behavior_protocols::SocialVerificationOutcome> {
        self.handle_npc_verification_dialogue_with_turns(
            commit_id,
            asker_id,
            target_id,
            request,
            location_id,
            witnesses,
            current_game_time,
            3,
        )
        .await
    }

    /// Cinematic, single-language NPC-to-NPC dialogue engine (M61-2, journal#1104):
    /// respects `max_turns` (`2` = crisp order/report + reply, `3` = adds brief closing reaction),
    /// enforces anti-echo subtext replies, uses localized spoken names (`spoken_npc_name_for_lang`),
    /// and emits `dialogue:cinematic_scene_generated`.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_npc_verification_dialogue_with_turns(
        &self,
        commit_id: &CommitId,
        asker_id: &EntityId,
        target_id: &EntityId,
        request: &crate::behavior_protocols::SocialVerificationRequest,
        location_id: &EntityId,
        witnesses: &[EntityId],
        current_game_time: f64,
        max_turns: u8,
    ) -> DomainResult<crate::behavior_protocols::SocialVerificationOutcome> {
        let clamped_turns = max_turns.clamp(2, 3);
        let asker = self
            .kg
            .get_npc(commit_id, asker_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(asker_id.clone()))?;
        let target = self
            .kg
            .get_npc(commit_id, target_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(target_id.clone()))?;
        self.guard_alive_for_ai(commit_id, &asker, "social_verification")
            .await?;
        self.guard_alive_for_ai(commit_id, &target, "social_verification")
            .await?;

        let view_asker = self
            .kg
            .query_for_npc(commit_id, asker_id, current_game_time)
            .await?;
        let view_target = self
            .kg
            .query_for_npc(commit_id, target_id, current_game_time)
            .await?;

        let mut physical_witnesses = witnesses.to_vec();
        if !physical_witnesses.contains(asker_id) {
            physical_witnesses.push(asker_id.clone());
        }
        if !physical_witnesses.contains(target_id) {
            physical_witnesses.push(target_id.clone());
        }

        let scene = SceneContext {
            location_id: location_id.clone(),
            weather: None,
            game_time_hours: current_game_time,
            player_activity: Some("watching two NPCs speak".into()),
            npc_activity: Some("npc_to_npc_scene".into()),
            nearby_npcs: physical_witnesses.clone(),
            nearby_items: vec![],
        };

        let active_lang = self.language_tracker.effective().effective_code;
        let is_ru = active_lang.eq_ignore_ascii_case("ru");
        let lang_directive = self.language_tracker.prompt_directive();
        let protagonist_name = self.protagonist_name_for_npc(&asker.id);
        let spoken_asker = crate::spoken_npc_name_for_lang(&asker.name, &active_lang);
        let spoken_target = crate::spoken_npc_name_for_lang(&target.name, &active_lang);

        // Turn 1: Asker approaches Target and delivers the exact concrete message/order in-character.
        let asker_dir = if is_ru {
            format!(
                "КИНЕМАТОГРАФИЧНАЯ СЦЕНА (1-я реплика из {clamped_turns} — ПЕРЕДАЧА СУТИ БЕЗ «ИКСПОРЧЕННОГО ТЕЛЕФОНА»):\n\
                 Ты только что подошёл вплотную к собеседнику: {spoken_target} (повод: «{}»). \
                 Ты говоришь НАПРЯМУЮ с ним/ней (НЕ с {protagonist_name} — никогда не зови собеседника именем «{protagonist_name}»!).\n\
                 - ТОЧНОСТЬ ПЕРЕДАЧИ (СТРОГО): {spoken_target} НЕ слышал(а) твоего предыдущего разговора! Передай исходную мысль, конкретное действие, предметы и место ПРЯМО И ПОНЯТНО, без приукрашиваний, загадок и туманных метафор (никаких «прихвати порядок» — назови конкретно, ЧТО убрать/сделать и ГДЕ).\n\
                 - Говори живо и по-человечески в 1–2 коротких фразах, со своим характером и статусом.\n\
                 - Обращайся естественно («Герда», «стражник», «ярл», «милорд») — НИКАКИХ «Вайтран Guard», «игрок», «Ваше Милостивое Величество» и ремарок в *звёздочках*.",
                request.claim_summary
            )
        } else {
            format!(
                "CINEMATIC SCENE (Turn 1 of {clamped_turns} — FAITHFUL RELAY, ZERO BROKEN TELEPHONE):\n\
                 You just walked right up to {spoken_target} regarding: '{}'. You are speaking DIRECTLY to {spoken_target} (NOT to {protagonist_name}).\n\
                 - STRICT RELAY FIDELITY: {spoken_target} was NOT part of your earlier conversation! Convey the exact core intent, concrete action, specific items/targets, and place PLAINLY without embellishment or vague metaphors.\n\
                 - Deliver your line in 1-2 natural spoken sentences true to your status and temperament.\n\
                 - Address {spoken_target} naturally — NEVER call them '{protagonist_name}', never say 'player', and NEVER narrate tools or *stage directions*.\n{lang_directive}",
                request.claim_summary
            )
        };
        let asker_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
            &asker,
            &view_asker,
            &scene,
            &asker_dir,
            None,
            Some(&protagonist_name),
            Some(&active_lang),
        );
        let asker_user_msg = if is_ru {
            format!(
                "Скажи {spoken_target} своими словами (живо, без канцелярита): {}",
                request.question_to_ask
            )
        } else {
            format!(
                "Say to {spoken_target} in your own natural voice: {}",
                request.question_to_ask
            )
        };
        let resp_asker_q = self
            .llm
            .generate(LlmRequest {
                npc: asker.clone(),
                knowledge: view_asker.clone(),
                scene: scene.clone(),
                user_message: asker_user_msg,
                system_directives: asker_dir,
                available_tools: vec![],
                vision_context: None,
                history_messages: vec![],
                turn_messages: vec![],
                state_augmentation: String::new(),
                rendered_system_prompt: Some(asker_prompt.full_text),
                conversation_id: None,
            })
            .await?;
        let asker_question_line = self.sanitize_and_normalize_spoken(&strip_speaker_prefix(
            &if resp_asker_q.reply_text.trim().is_empty() {
                request.question_to_ask.clone()
            } else {
                resp_asker_q.reply_text.trim().to_string()
            },
            &spoken_asker,
        ));

        // Turn 2: Target consults their own fresh per-NPC KG + persona, replies aloud without echoing,
        // and may execute real follow-up MCP tools (e.g., adjust_relationship / report_crime).
        let target_tools: Vec<ToolDefinition> = self
            .mcp
            .eligible_tools(&target, &scene)
            .into_iter()
            .filter(|t| {
                t.kind != crate::ports::ToolKind::Query
                    && t.name != crate::behavior_protocols::TOOL_VERIFY_CLAIM_WITH_NPC
                    && t.name != crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE
            })
            .collect();
        let target_dir = if is_ru {
            format!(
                "КИНЕМАТОГРАФИЧНАЯ СЦЕНА (ответ, реплика 2 из {clamped_turns}):\n\
                 К тебе вплотную подошёл {spoken_asker} (повод: «{}»). \
                 Ты отвечаешь НАПРЯМУЮ ему/ей (НЕ {protagonist_name} — никогда не зови {spoken_asker} именем «{protagonist_name}»!).\n\
                 - ГЛАВНОЕ ПРАВИЛО КИНО (АНТИ-ЭХО): НИКОГДА не повторяй дословно фразы и список предметов, которые только что назвал {spoken_asker}! Отвечай на смысл, эмоцию или действие (например: «Понял, ярл, уже иду» / «Опять за ними убирать… сейчас приберу» / «Наконец-то, хоть дышать стало легче»).\n\
                 - УТОЧНЯЮЩИЕ ВОПРОСЫ (ЕСЛИ НЕЯСНО): если в словах {spoken_asker} не хватает важных деталей (непонятно, какие именно предметы, где именно, кому передать или что конкретно сделать), НЕ гадай и НЕ кивай молча — задай 1 короткий прямой уточняющий вопрос со знаком «?» (например: «А что именно там убрать и где?»). Если всё уже понятно — просто ответь по делу без лишних вопросов.\n\
                 - Ответь живо в 1–2 коротких фразах (8–22 слова). Без «Вашего Милостивого Величества», без «Вайтран Guard», без канцелярита.\n\
                 - Упоминай {protagonist_name} только если речь реально о нём. Если {protagonist_name} соврал или навредил — молча вызови `adjust_relationship` или `report_crime`.",
                request.claim_summary
            )
        } else {
            format!(
                "CINEMATIC SCENE (Reply, Turn 2 of {clamped_turns}):\n\
                 {spoken_asker} just walked right up to you regarding: '{}'. \
                 You are speaking DIRECTLY to {spoken_asker} (NOT to {protagonist_name}!).\n\
                 - STRICT ANTI-ECHO RULE: NEVER parrot back {spoken_asker}'s wording or list of items verbatim! React to the intent, emotion, or consequence in 1-2 crisp spoken sentences (8-22 words).\n\
                 - CLARIFYING QUESTIONS (WHEN UNCLEAR/INCOMPLETE): if {spoken_asker}'s words are vague, ambiguous, or missing key details (which exact items, where, who, or what to do), DO NOT guess or passively nod — ask 1 short, direct clarifying question ending in '?' (e.g. 'Which exact items, and where in the hall?'). If everything is already clear, reply directly without filler questions.\n\
                 - Only mention {protagonist_name} if the topic actually involves them (never say 'player'). If they lied or caused harm, silently call `adjust_relationship` or `report_crime`.\n{lang_directive}",
                request.claim_summary
            )
        };
        let target_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
            &target,
            &view_target,
            &scene,
            &target_dir,
            None,
            Some(&protagonist_name),
            Some(&active_lang),
        );
        let target_user_msg = if is_ru {
            format!("{spoken_asker} говорит тебе: «{asker_question_line}»")
        } else {
            format!("{spoken_asker} says to you: \"{asker_question_line}\"")
        };
        let mut resp_target = self
            .llm
            .generate(LlmRequest {
                npc: target.clone(),
                knowledge: view_target.clone(),
                scene: scene.clone(),
                user_message: target_user_msg,
                system_directives: target_dir.clone(),
                available_tools: target_tools,
                vision_context: None,
                history_messages: vec![],
                turn_messages: vec![],
                state_augmentation: String::new(),
                rendered_system_prompt: Some(target_prompt.full_text.clone()),
                conversation_id: None,
            })
            .await?;
        if resp_target.reply_text.trim().is_empty() {
            let follow_up_msg = if is_ru {
                format!("{spoken_asker} ждёт твоего ответа вслух на: «{asker_question_line}»")
            } else {
                format!(
                    "{spoken_asker} is waiting right in front of you for your spoken answer to: \"{asker_question_line}\""
                )
            };
            let follow_up = self
                .llm
                .generate(LlmRequest {
                    npc: target.clone(),
                    knowledge: view_target.clone(),
                    scene: scene.clone(),
                    user_message: follow_up_msg,
                    system_directives: target_dir,
                    available_tools: vec![],
                    vision_context: None,
                    history_messages: vec![],
                    turn_messages: vec![],
                    state_augmentation: String::new(),
                    rendered_system_prompt: Some(target_prompt.full_text),
                    conversation_id: None,
                })
                .await?;
            resp_target.reply_text = follow_up.reply_text;
        }
        let raw_target_reply = resp_target.reply_text.trim().to_string();
        let target_reply_line = self.sanitize_and_normalize_spoken(&strip_speaker_prefix(
            &strip_speaker_prefix(&raw_target_reply, &target.name),
            &spoken_target,
        ));

        // Execute any follow-up MCP tools chosen by Target (e.g., adjust_relationship on player)
        let mut extra_deltas: Vec<GraphDelta> = Vec::new();
        let mut target_commands: Vec<GameCommand> = Vec::new();
        for call in &resp_target.tool_calls {
            if call.name == "adjust_relationship" {
                let (maybe_delta, _) = self
                    .execute_adjust_relationship(commit_id, &target, current_game_time, call)
                    .await;
                if let Some(d) = maybe_delta {
                    extra_deltas.push(d);
                }
            } else if call.name == crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE {
                continue;
            } else if let Ok(cmd) = self.mcp.validate_and_translate(&target, &scene, call).await {
                target_commands.push(cmd);
            }
        }

        // Turn 3: Run when `max_turns >= 3` OR dynamically when `max_turns == 2` and Target asked
        // a direct clarifying question (`?`) in Turn 2 (M62-2, journal#1112, #1117).
        // For clear routine orders/reports (`max_turns == 2` with no `?`), skip Turn 3 to avoid filler!
        let needs_clarification = clamped_turns == 2 && target_reply_line.contains('?');
        let asker_closing_line = if clamped_turns >= 3 || needs_clarification {
            let closing_dir = if needs_clarification {
                if is_ru {
                    format!(
                        "КИНЕМАТОГРАФИЧНАЯ СЦЕНА (ответ на уточняющий вопрос, реплика 3 из 3):\n\
                         Ты стоишь ПРЯМО ПЕРЕД {spoken_target}, и он(а) только что задал(а) тебе прямой уточняющий вопрос по твоим словам.\n\
                         Ответь ПРЯМО, КОНКРЕТНО и коротко (1–2 фразы, 8–24 слова): дай недостающие детали (какие именно предметы, где именно, от кого приказ или что конкретно сделать).\n\
                         - НЕ уходи от ответа и НЕ выдумывай факты, которых ты не знаешь."
                    )
                } else {
                    format!(
                        "CINEMATIC SCENE (Clarification Answer, Turn 3 of 3):\n\
                         You are standing RIGHT IN FRONT of {spoken_target} and they just asked you a direct clarifying question.\n\
                         Answer DIRECTLY, CONCRETELY, and briefly (1-2 sentences, 8-24 words): supply the exact missing details (which items, where, who ordered it, or what to do) without filler or invented facts.\n{lang_directive}"
                    )
                }
            } else if is_ru {
                format!(
                    "КИНЕМАТОГРАФИЧНАЯ СЦЕНА (финальная короткая реплика 3 из 3):\n\
                     Ты стоишь ПРЯМО ПЕРЕД {spoken_target}, и тебе только что ответили. \
                     Отреагируй в 1 очень короткой живой фразе (5–14 слов) — кивок, ворчание, облегчение или сухое одобрение.\n\
                     - НЕ повторяй слова {spoken_target} и НЕ выдумывай новые поручения, записки или посторонних людей."
                )
            } else {
                format!(
                    "CINEMATIC SCENE (Final Turn 3 of 3):\n\
                     You are standing RIGHT IN FRONT of {spoken_target} and they just answered you. \
                     React naturally in 1 very short spoken sentence (5-14 words) — no echo, no invented details or side-orders.\n{lang_directive}"
                )
            };
            let closing_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
                &asker,
                &view_asker,
                &scene,
                &closing_dir,
                None,
                Some(&protagonist_name),
                Some(&active_lang),
            );
            let closing_user_msg = if is_ru {
                format!("{spoken_target} отвечает: «{target_reply_line}»")
            } else {
                format!("{spoken_target} replied: \"{target_reply_line}\"")
            };
            let resp_closing = self
                .llm
                .generate(LlmRequest {
                    npc: asker.clone(),
                    knowledge: view_asker,
                    scene: scene.clone(),
                    user_message: closing_user_msg,
                    system_directives: closing_dir,
                    available_tools: vec![],
                    vision_context: None,
                    history_messages: vec![],
                    turn_messages: vec![],
                    state_augmentation: String::new(),
                    rendered_system_prompt: Some(closing_prompt.full_text),
                    conversation_id: None,
                })
                .await?;
            let line = self.sanitize_and_normalize_spoken(&strip_speaker_prefix(
                &strip_speaker_prefix(resp_closing.reply_text.trim(), &asker.name),
                &spoken_asker,
            ));
            if needs_clarification {
                self.debug_cb
                    .emit(
                        "dialogue:clarification_turn_triggered",
                        serde_json::json!({
                            "asker_id": asker.id,
                            "target_id": target.id,
                            "question_preview": target_reply_line.chars().take(120).collect::<String>(),
                            "answer_preview": line.chars().take(120).collect::<String>(),
                        }),
                    )
                    .await;
            }
            line
        } else {
            String::new()
        };

        // Commit verified [FACT] node scoped strictly to physical witnesses (INV-1 preserved).
        let fact_node_id = format!("fact_verify_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let mut patches = extra_deltas;
        patches.push(GraphDelta::UpsertNode(GraphNode {
            id: fact_node_id.clone(),
            kind: NodeKind::Event,
            label: format!("Verified with {}: {}", target.name, request.claim_summary),
            summary: format!(
                "{} asked {} about '{}'. {} answered: \"{}\"",
                asker.name, target.name, request.claim_summary, target.name, target_reply_line
            ),
            game_time: current_game_time,
            metadata: HashMap::from([
                ("verification_asker".into(), serde_json::json!(asker.id)),
                ("verification_target".into(), serde_json::json!(target.id)),
                ("claim_summary".into(), serde_json::json!(request.claim_summary)),
            ]),
        }));
        for wit in &physical_witnesses {
            patches.push(GraphDelta::GrantAcl(AclGrant {
                node_id: fact_node_id.clone(),
                scope: AclScope::Npc(wit.clone()),
                known_since_game_time: current_game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(crate::model::EpistemicProvenance::SawFirsthand),
            }));
        }
        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!("Social verification: {} -> {}", asker.name, target.name),
                None,
                patches,
            )
            .await?;

        // Synthesize TTS WAVs for all 3 spoken verification turns so the game adapter + RVC
        // layer can play the full NPC-to-NPC exchange in serialized 3D spatial audio.
        let asker_prof = self.resolve_live_voice_profile(&asker);
        let target_prof = self.resolve_live_voice_profile(&target);
        let mut spoken_commands = Vec::new();
        for (speaker, listener, prof, line) in [
            (&asker, &target, &asker_prof, asker_question_line.as_str()),
            (&target, &asker, &target_prof, target_reply_line.as_str()),
            (&asker, &target, &asker_prof, asker_closing_line.as_str()),
        ] {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (audio_path, duration_ms, voice_profile) =
                match self.tts.synthesize(trimmed, prof).await {
                    Ok(res) => (res.audio_path, res.duration_ms, Some(res.voice_profile)),
                    Err(_) => (
                        None,
                        ((trimmed.chars().count() as u64) * 55).clamp(1800, 9000),
                        Some(prof.clone()),
                    ),
                };
            spoken_commands.push(GameCommand::NpcSpeakAmbient {
                request_id: format!("req_verify_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                npc_id: speaker.id.clone(),
                npc_name: speaker.name.clone(),
                text: trimmed.to_string(),
                voice_profile,
                audio_path,
                duration_ms,
                spatial_3d: true,
                listener_npc_id: Some(listener.id.clone()),
            });
        }

        self.debug_cb
            .emit(
                "dialogue:cinematic_scene_generated",
                serde_json::json!({
                    "lang": active_lang,
                    "max_turns": clamped_turns,
                    "actual_turns": spoken_commands.len(),
                    "asker_id": asker.id,
                    "target_id": target.id,
                    "total_chars": asker_question_line.chars().count()
                        + target_reply_line.chars().count()
                        + asker_closing_line.chars().count(),
                }),
            )
            .await;

        self.debug_cb
            .emit(
                "voice:social_verification_completed",
                serde_json::json!({
                    "commit_id": next_commit,
                    "asker_id": asker.id,
                    "asker_name": asker.name,
                    "target_id": target.id,
                    "target_name": target.name,
                    "claim_summary": request.claim_summary,
                    "spoken_turns": spoken_commands.len(),
                    "tool_calls_count": resp_target.tool_calls.len(),
                    "witnesses_count": physical_witnesses.len(),
                }),
            )
            .await;

        Ok(crate::behavior_protocols::SocialVerificationOutcome {
            commit_id: next_commit,
            asker_id: asker.id,
            asker_name: asker.name,
            target_id: target.id,
            target_name: target.name,
            claim_summary: request.claim_summary.clone(),
            asker_question_line,
            target_reply_line,
            asker_closing_line,
            spoken_commands,
            target_tool_calls: resp_target.tool_calls,
            target_commands,
            fact_node_id,
        })
    }

    /// M64-1 (journal#1136, #1137): Collects live known actor IDs (`npc_id` + `base_form_id`, plus
    /// `prior_history` actors when live perception is active) and live ground item `ref_id`s
    /// (prioritizing dynamic `0xFF*` spawns and caller-relative items) for strict PASM ID validation.
    fn collect_known_perception_ids(
        &self,
        caller_npc_id: &str,
        prior_history: &[crate::action_graph::PriorGraphSegment],
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        let fresh = self.live_perception.list_fresh();
        if fresh.is_empty() {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let mut known_actors: Vec<String> = Vec::new();
        let mut push_actor = |id: &str| {
            let t = id.trim();
            if !t.is_empty() && !known_actors.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                known_actors.push(t.to_string());
            }
        };
        for obs in &fresh {
            push_actor(&obs.npc_id);
            if let Some(ref base) = obs.base_form_id {
                push_actor(base);
            }
        }
        for seg in prior_history {
            push_actor(&seg.actor_id);
        }

        // Prioritize the caller's own observation first so item distances are caller-relative.
        let mut ordered_obs = fresh;
        ordered_obs.sort_by_key(|o| {
            if o.npc_id.eq_ignore_ascii_case(caller_npc_id) {
                0u8
            } else {
                1u8
            }
        });
        let mut all_items: Vec<crate::perception::NearbyGroundItem> = Vec::new();
        let mut seen_refs = std::collections::HashSet::new();
        for obs in ordered_obs {
            for it in obs.nearby_items {
                if seen_refs.insert(it.ref_id.to_ascii_lowercase()) {
                    all_items.push(it);
                }
            }
        }
        all_items.sort_by(|a, b| {
            let a_dyn = a.ref_id.to_ascii_lowercase().starts_with("0xff");
            let b_dyn = b.ref_id.to_ascii_lowercase().starts_with("0xff");
            b_dyn.cmp(&a_dyn).then_with(|| {
                a.distance_meters
                    .partial_cmp(&b.distance_meters)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        let known_items: Vec<String> = all_items.iter().map(|it| it.ref_id.clone()).collect();
        let item_hints: Vec<String> = all_items
            .iter()
            .take(16)
            .map(|it| format!("{} (ref_id: {}, {:.1}m)", it.name, it.ref_id, it.distance_meters))
            .collect();
        (known_actors, known_items, item_hints)
    }

    /// M59-4 (journal#1048): Decentralized multi-agent Action Graph handoff continuation.
    ///
    /// Invokes the `next_responsible` NPC's own LLM agent with:
    /// 1. Its own persona, Knowledge Graph view, and live scene (`nearby_npcs`, `nearby_items`).
    /// 2. The COMPLETE preceding Action Graph history (`prior_history`) so the agent sees every
    ///    previous agent's steps and outcomes.
    /// 3. The mandatory typed communication contract (`next_responsible: { entity_type: "npc", entity_id: "..." }`
    ///    OR `chain_complete: true, next_responsible: null`) enforced via PASM self-correction retries.
    pub async fn plan_handoff_continuation(
        &self,
        commit_id: &CommitId,
        next_npc_id: &EntityId,
        scene: &SceneContext,
        root_plan_id: &str,
        cascade_depth: u8,
        prior_history: &[crate::action_graph::PriorGraphSegment],
        handoff_dialogue_summary: &str,
        incoming_metadata: &serde_json::Value,
        incoming_expected_artifact: Option<&serde_json::Value>,
        incoming_authority: Option<&crate::authority::AuthorityAssessment>,
    ) -> DomainResult<Option<crate::action_graph::ActionGraphPlan>> {
        if cascade_depth > crate::action_graph::DEFAULT_MAX_CASCADE_DEPTH {
            return Ok(None);
        }
        let Some(npc) = self.kg.get_npc(commit_id, next_npc_id).await? else {
            return Ok(None);
        };
        if self
            .guard_alive_for_ai(commit_id, &npc, "handoff_continuation")
            .await
            .is_err()
        {
            return Ok(None);
        }
        let view = self
            .kg
            .query_for_npc(commit_id, &npc.id, scene.game_time_hours)
            .await?;
        let protagonist_name = self.protagonist_name_for_npc(&npc.id);
        let active_lang = self.language_tracker.effective().effective_code;
        let is_ru = active_lang.eq_ignore_ascii_case("ru");
        let lang_directive = self.language_tracker.prompt_directive();
        let spoken_self = crate::spoken_npc_name_for_lang(&npc.name, &active_lang);

        // Epistemic neighbor-only isolation (journal#1048 refinement, INV-1):
        // Each NPC only knows its immediate predecessor neighbor PLUS — if this NPC already
        // received an order earlier in the same chain — the issuer who personally gave THEM
        // that order (chain-of-command memory, M61-2, journal#1104).
        let prev_seg = prior_history.last();
        let history_block = if let Some(prev) = prev_seg {
            let prev_spoken = crate::spoken_npc_name_for_lang(&prev.actor_name, &active_lang);
            let spoken = prev
                .spoken_summary
                .as_deref()
                .map(|s| {
                    if is_ru {
                        format!(" | Что он(а) тебе сказал(а): {s}")
                    } else {
                        format!(" | What they told you: {s}")
                    }
                })
                .unwrap_or_default();
            if is_ru {
                format!(
                    "Непосредственный собеседник: {prev_spoken} ({}) | Его/её задача: «{}»{}",
                    prev.actor_id, prev.trigger_summary, spoken
                )
            } else {
                format!(
                    "Immediate predecessor: {prev_spoken} ({}) | Their task: '{}'{}",
                    prev.actor_id, prev.trigger_summary, spoken
                )
            }
        } else if is_ru {
            "(нет предшественника)".to_string()
        } else {
            "(no immediate predecessor)".to_string()
        };

        // Recover original issuer ONLY if this NPC personally acted in an earlier segment of `prior_history`
        // (i.e. `prior_history[idx - 1]` handed off directly to `npc.id` — 100% INV-1 compliant!).
        let original_issuer: Option<(String, String)> = prior_history
            .iter()
            .enumerate()
            .find(|(idx, seg)| *idx > 0 && seg.actor_id.eq_ignore_ascii_case(&npc.id))
            .map(|(idx, _)| {
                let issuer = &prior_history[idx - 1];
                (
                    issuer.actor_id.clone(),
                    crate::spoken_npc_name_for_lang(&issuer.actor_name, &active_lang),
                )
            })
            .filter(|(issuer_id, _)| {
                !prev_seg.is_some_and(|p| p.actor_id.eq_ignore_ascii_case(issuer_id))
            });

        let summary_lower = handoff_dialogue_summary.to_ascii_lowercase();
        let prev_did_pickup = prev_seg.is_some_and(|p| {
            p.executed_steps
                .iter()
                .any(|s| s.starts_with("pickup_item(ok)"))
        });
        let is_completion_report = prev_did_pickup
            || [
                "убрала",
                "убрал",
                "убрано",
                "прибрала",
                "прибрал",
                "прибран",
                "пол чист",
                "зал чист",
                "снова в порядке",
                "выполнено",
                "готово",
                "cleaned up",
                "all clean",
                "picked up",
                "task done",
            ]
            .iter()
            .any(|kw| summary_lower.contains(kw));

        self.debug_cb
            .emit(
                "action_graph:chain_of_command_hint",
                serde_json::json!({
                    "root_plan_id": root_plan_id,
                    "npc_id": npc.id,
                    "original_issuer_id": original_issuer.as_ref().map(|(id, _)| id.as_str()),
                    "is_completion_report": is_completion_report,
                }),
            )
            .await;

        let chain_of_command_block = if is_completion_report {
            if let Some((ref issuer_id, ref issuer_name)) = original_issuer {
                if is_ru {
                    format!(
                        "\nЦЕПОЧКА КОМАНДОВАНИЯ (ОТЧЁТ О ВЫПОЛНЕНИИ — СТРОГО):\n\
                         - Задача УЖЕ ВЫПОЛНЕНА. Ты лично помнишь, что изначально приказ тебе дал(а): {issuer_name} ({issuer_id}).\n\
                         - Подойди (`approach_actor`) и коротко доложи ОДИН РАЗ напрямую {issuer_name} (`talk_to_npc` с `target: \"{issuer_id}\"`, `max_turns: 2`), что всё сделано, и ОБЯЗАТЕЛЬНО поставь `next_responsible: null` (чтобы цепочка красиво завершилась!).\n\
                         - НИКОГДА не передавай отчёт о завершённой уборке другим стражникам или случайным коллегам!"
                    )
                } else {
                    format!(
                        "\nCHAIN OF COMMAND (COMPLETION REPORT — STRICT):\n\
                         - The task is ALREADY COMPLETED. You personally remember that {issuer_name} ({issuer_id}) originally gave you this order.\n\
                         - Walk over (`approach_actor`) and report completion ONCE directly to {issuer_name} (`talk_to_npc` with `target: \"{issuer_id}\"`, `max_turns: 2`), and MUST set `next_responsible: null` so the graph ends cleanly.\n\
                         - NEVER relay a finished-chore report sideways to random coworkers or other guards!"
                    )
                }
            } else if is_ru {
                "\nЦЕПОЧКА КОМАНДОВАНИЯ (ОТЧЁТ О ВЫПОЛНЕНИИ — СТРОГО):\n\
                 - Задача УЖЕ ВЫПОЛНЕНА. НИКОГДА не перекладывай этот отчёт на других стражников/коллег — просто заверши цепочку (`next_responsible: null`)!"
                    .to_string()
            } else {
                "\nCHAIN OF COMMAND (COMPLETION REPORT — STRICT):\n\
                 - The task is ALREADY COMPLETED. NEVER relay this report sideways to other guards/coworkers — terminate the chain cleanly (`next_responsible: null`)!"
                    .to_string()
            }
        } else {
            String::new()
        };

        let available_npcs_block = if scene.nearby_npcs.is_empty() {
            if is_ru {
                "(рядом никого не обнаружено)".to_string()
            } else {
                "(none detected)".to_string()
            }
        } else {
            scene
                .nearby_npcs
                .iter()
                .map(|s| format!("  - {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let available_items_block = if scene.nearby_items.is_empty() {
            if is_ru {
                "(предметов поблизости не обнаружено)".to_string()
            } else {
                "(no loose items detected)".to_string()
            }
        } else {
            scene
                .nearby_items
                .iter()
                .map(|s| format!("  - {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let metadata_block = if !incoming_metadata.is_null() {
            let meta_json = serde_json::to_string(incoming_metadata).unwrap_or_default();
            if is_ru {
                format!(
                    "\nОБЩИЙ JSON-БУФЕР `metadata` ОТ ПРЕДЫДУЩЕГО АГЕНТА (ТОЛЬКО ОБЪЕКТЫ И ОПИСАНИЯ, НЕ СУБЪЕКТЫ):\n\
                     ```json\n{meta_json}\n```\n\
                     - В `metadata` лежат точные игровые `ref_id`, названия, описания и назначение предметов/объектов для этой задачи (у NPC нет визуального зрения на сырые RefID, поэтому доверяй этим описаниям!).\n\
                     - ВАЖНО: в `approach_object` / `pickup_item` и в `metadata` используй ТОЛЬКО настоящие hex `0x...` ID из `metadata` или списка `ДОСТУПНЫЕ ПРЕДМЕТЫ` ниже — НИКОГДА не выдумывай текстовые заглушки вроде `throne_hall_cabbage`! Если точного `0x...` `ref_id` нет, используй `scan_nearby_items` + `$found_item_ref_id`.\n\
                     - Если в `metadata` перечислено НЕСКОЛЬКО конкретных предметов для уборки/взаимодействия (с их настоящими `0x...` `ref_id` и `name`), обработай КАЖДЫЙ из них последовательными парами `approach_object` + `pickup_item` с их точными `item_ref_id` и `item_name` (не ограничивайся одним предметом!).\n\
                     - Ты также можешь дополнить поле `metadata` описательными данными об объектах/предметах, но НИКОГДА не записывай в `metadata` субъектов/исполнителей или поля маршрутизации (`target_cleaner`, `messenger`, `next_actor`) — для передачи хода существует ТОЛЬКО `next_responsible`."
                )
            } else {
                format!(
                    "\nSHARED ACTION-GRAPH `metadata` JSON BUFFER FROM PREDECESSOR (OBJECTS & DESCRIPTIONS ONLY, NEVER SUBJECTS):\n\
                     ```json\n{meta_json}\n```\n\
                     - `metadata` holds concrete object `ref_id`s, names, descriptions, and purposes for this task (NPCs lack visual sight of raw RefIDs, so rely on these descriptions!).\n\
                     - IMPORTANT: in `approach_object` / `pickup_item` and `metadata`, ONLY use real hex `0x...` IDs copied verbatim from `metadata` or `AVAILABLE ITEMS` below — NEVER invent placeholder slugs like `throne_hall_cabbage`! If no real `0x...` `ref_id` is available, use `scan_nearby_items` + `$found_item_ref_id`.\n\
                     - If `metadata` lists MULTIPLE concrete items to clean up or interact with (with real `0x...` `ref_id` and `name`), handle EVERY listed item using sequential `approach_object` + `pickup_item` steps with their exact `item_ref_id` and `item_name` (do not stop after just one item!).\n\
                     - You may extend `metadata` with additional descriptive object/item notes, but NEVER store subjects/NPCs or delegation-routing keys (`target_cleaner`, `messenger`, `next_actor`) in `metadata` — `next_responsible` is the sole routing field."
                )
            }
        } else if is_ru {
            "\nОБЩИЙ JSON-БУФЕР `metadata`: ты можешь опционально передать в `execute_action_pipeline.metadata` описательные данные ТОЛЬКО об объектах/предметах (ТОЛЬКО реальные `0x...` `ref_id` из `ДОСТУПНЫЕ ПРЕДМЕТЫ` ниже — никогда не выдумывай текстовые ID! Плюс название, описание, назначение). НИКОГДА не записывай туда субъектов/исполнителей или маршрутизацию — для этого есть `next_responsible`."
                .to_string()
        } else {
            "\nSHARED `metadata` JSON BUFFER: you may optionally pass descriptive OBJECT/ITEM metadata only (ONLY real `0x...` `ref_id`s copied from `AVAILABLE ITEMS` below — never invent placeholder slugs! Plus name, description, purpose) in `execute_action_pipeline.metadata`. NEVER store subjects/actors or routing fields in `metadata` — use `next_responsible` for delegation."
                .to_string()
        };

        if let Some(auth) = incoming_authority {
            self.debug_cb
                .emit(
                    "authority:assessed",
                    serde_json::json!({
                        "root_plan_id": root_plan_id,
                        "to_npc_id": npc.id,
                        "to_npc_name": npc.name,
                        "relation": auth.relation.as_str(),
                        "can_bind_artifact_obligation": auth.can_bind_artifact_obligation,
                        "reason": auth.reason,
                    }),
                )
                .await;
        }
        let is_binding_authority = incoming_authority
            .map(|a| a.can_bind_artifact_obligation)
            .unwrap_or(false)
            && crate::personas::npc_crafting_role(&npc.id, &npc.name).is_some();

        let expected_artifact_block = if let Some(exp_art) = incoming_expected_artifact
            .filter(|v| !v.is_null())
        {
            let exp_json = serde_json::to_string_pretty(exp_art).unwrap_or_default();
            let catalog_snippet = if let Some(role) =
                crate::personas::npc_crafting_role(&npc.id, &npc.name)
            {
                let view = crate::artifacts::ArtifactCatalog::default_catalog().for_role(role);
                let cat_json = serde_json::to_string(&view).unwrap_or_default();
                if is_ru {
                    format!("\nТВОЙ ДОСТУПНЫЙ КАТАЛОГ КРАФТА (используй ТОЛЬКО эти `template_id`, `triggers` и `effects`):\n{cat_json}")
                } else {
                    format!("\nYOUR AVAILABLE CRAFTING CATALOG (use ONLY these `template_id`, `triggers`, and `effects`):\n{cat_json}")
                }
            } else {
                String::new()
            };
            if is_binding_authority {
                if is_ru {
                    format!(
                        "\nАВТОРИТЕТНОЕ РАСПОРЯЖЕНИЕ НАЧАЛЬСТВА (`expected_artifact`, статус: {} — ОБЯЗАТЕЛЬНО К ИСПОЛНЕНИЮ):\n\
                         ```json\n{exp_json}\n```{catalog_snippet}\n\
                         - Собеседник обладает прямой законной властью над тобой в мире игры. Если запрос лорно возможен в рамках твоего каталога — ты ОБЯЗАН включить шаг `craft_custom_item` (созданный `artifact_id` автоматически запишется в `metadata.crafted_artifacts`) и передать предмет по назначению.\n\
                         - Если получатель предмета — путник/игрок (`recipient` указывает на путника/гостя/игрока), ОБЯЗАТЕЛЬНО добавь ПОСЛЕ `craft_custom_item` шаги: `approach_actor` с `target: \"player\"`, затем `transfer_item` с `target: \"player\"`, `direction: \"give\"`, `item_name` = точному `display_name` созданного предмета.\n\
                         - Выйти без создания предмета допустимо ТОЛЬКО если запрос абсолютно невозможен по лору (укажи `obligation_status: \"impossible_by_lore\"` и причину).",
                        incoming_authority.map(|a| a.relation.as_str()).unwrap_or("direct_superior")
                    )
                } else {
                    format!(
                        "\nAUTHORITATIVE SUPERIOR DIRECTIVE (`expected_artifact`, relation: {} — BINDING):\n\
                         ```json\n{exp_json}\n```{catalog_snippet}\n\
                         - The requester holds legitimate in-world authority over you. If the request is lore-plausible within your catalog, you MUST include a `craft_custom_item` step (the created `artifact_id` is automatically written back into `metadata.crafted_artifacts`) and deliver it as instructed.\n\
                         - If the intended recipient is the traveler/player, you MUST chain AFTER `craft_custom_item`: `approach_actor` with `target: \"player\"`, then `transfer_item` with `target: \"player\"`, `direction: \"give\"`, and `item_name` matching the exact `display_name` you crafted.\n\
                         - Declining without crafting is ONLY permitted if the request is genuinely impossible by lore (`obligation_status: \"impossible_by_lore\"` + `obligation_reason`).",
                        incoming_authority.map(|a| a.relation.as_str()).unwrap_or("direct_superior")
                    )
                }
            } else if is_ru {
                format!(
                    "\nОЖИДАЕМЫЙ / ЗАПРОШЕННЫЙ ПРЕДМЕТ (`expected_artifact` на узле графа — НЕ приказ системы, а описание запроса собеседника):\n\
                     ```json\n{exp_json}\n```{catalog_snippet}\n\
                     - Оцени этот запрос строго в образе с учётом ЛОРА, пределов своего ремесла, твоих отношений с собеседником (рыночный заказ с оплатой или просьба равного/незнакомца) и здравого смысла.\n\
                     - Если ты РЕШАЕШЬ создать предмет — добавь шаг `craft_custom_item` (с валидными полями из твоего каталога выше; созданный `artifact_id` автоматически запишется в `metadata.crafted_artifacts` графа) и при необходимости передай его через `approach_actor` + `transfer_item`.\n\
                     - Если запрос невозможен по лору, вне твоих умений, не оплачен или ты отказываешься его выполнять — НЕ создавай предмет, а явно укажи `obligation_status: \"refused\"` (или `\"deferred\"`) и `obligation_reason` в образе."
                )
            } else {
                format!(
                    "\nREQUESTED / EXPECTED ITEM SPECIFICATION (`expected_artifact` on handoff edge — neutral context, NOT a system order):\n\
                     ```json\n{exp_json}\n```{catalog_snippet}\n\
                     - Evaluate this request strictly in character based on LORE plausibility, your craft/skill limits, your relationship/terms with the requester (commercial payment or peer/stranger), and your values.\n\
                     - If you DECIDE to create the item, include a `craft_custom_item` step using valid fields from your catalog above (the created `artifact_id` is automatically written back into `metadata.crafted_artifacts` for downstream NPCs), followed by `approach_actor` + `transfer_item` if appropriate.\n\
                     - If the request is lore-breaking, outside your craft, unpaid, unauthorized, or you choose not to fulfill it, DO NOT craft it — explicitly set `obligation_status: \"refused\"` (or `\"deferred\"`) with an in-character `obligation_reason`."
                )
            }
        } else {
            String::new()
        };

        let sys_dir = if is_ru {
            format!(
                "ПЕРЕДАЧА ЭСТАФЕТЫ ДЕЙСТВИЙ (root_plan_id={root_plan_id}, depth={cascade_depth}):\n\
                 Ты — {spoken_self} ({npc_id}). Собеседник только что передал тебе поручение, просьбу или отчёт.\n\
                 КОНТЕКСТ ОТ СОБЕСЕДНИКА:\n{history_block}{chain_of_command_block}{metadata_block}{expected_artifact_block}\n\n\
                 ДОСТУПНЫЕ ПЕРСОНАЖИ В ЛОКАЦИИ (отсортированы от ближайших к тебе; копируй точный `entity_id`, НИКОГДА не выдумывай `0x00000000` и не выбирай себя `{npc_id}`):\n{available_npcs_block}\n\n\
                 ДОСТУПНЫЕ ПРЕДМЕТЫ В ЛОКАЦИИ (копируй точный hex `0x...` `ref_id`, НИКОГДА не выдумывай текстовые ID):\n{available_items_block}\n\n\
                 ПРАВИЛА ПЛАНА (`execute_action_pipeline`):\n\
                 - Составь ТОЛЬКО СВОЙ участок шагов в пределах своей роли.\n\
                 - ВСЕГДА используй ЧИСТЫЕ hex ID (например `0x000D16E1` из списка выше — никогда не пиши имена и никогда `{npc_id}`) в `steps[*].target` и `next_responsible.entity_id`.\n\
                 - Если нужно подойти и поговорить с кем-то — ставь `approach_actor` + `talk_to_npc` (`max_turns: 2` для приказов и отчётов).\n\
                 - ПЕРЕДАЧА СМЫСЛА В `talk_to_npc.question` (БЕЗ «ИКСПОРЧЕННОГО ТЕЛЕФОНА»): если ты обращаешься к персонажу, который НЕ участвовал в предыдущем разговоре, формулируй `question` максимально чётко, прямо и без приукрашиваний — обязательно передай изначальную суть поручения (от кого приказ, ЧТО именно сделать, КАКИЕ предметы/цели и ГДЕ), чтобы собеседник сразу понял задачу и смог её выполнить!\n\
                 - Если следующий персонаж должен что-то ДЕЛАТЬ (передать приказ, убрать, проверить), укажи `next_responsible`: `{{\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}}`.\n\
                 - Если задача завершена или ты просто докладываешь о выполнении — ставь `next_responsible: null` (граф завершится автоматически). НИКОГДА не устраивай пинг-понг и не передавай рутинные отчёты случайным коллегам/стражникам!\n\
                 - Для уборки предметов: если точные `0x...` `ref_id` уже известны из `metadata` или `ДОСТУПНЫЕ ПРЕДМЕТЫ`, ставь напрямую пары `approach_object` + `pickup_item` с точными `0x...` `item_ref_id` для КАЖДОГО предмета (НЕ смешивай `$found_item_ref_id` с конкретными `0x...` ID, иначе они совпадут на одном предмете!). Если ID неизвестны — используй `scan_nearby_items` → `approach_object` (`$found_item_ref_id`) → `pickup_item`. НИКОГДА не вызывай `drop_item` после уборки! Затем подойди и доложи.\n\
                 - НИКОГДА не используй `report_to_authority` для бытовых отчётов (только для реальных преступлений).\n\
                 - К {protagonist_name} обращайся по имени (никогда не говори «игрок»).",
                npc_id = npc.id,
            )
        } else {
            format!(
                "MULTI-AGENT ACTION GRAPH HANDOFF (root_plan_id={root_plan_id}, depth={cascade_depth}):\n\
                 You are {spoken_self} ({npc_id}). Your immediate neighbor just approached you with a request, order, or report.\n\
                 IMMEDIATE PREDECESSOR CONTEXT (you only know what this person directly told you):\n{history_block}{chain_of_command_block}{metadata_block}{expected_artifact_block}\n\n\
                 AVAILABLE NPCS IN THIS LOCATION (sorted nearest-first from you; copy exact `entity_id`, NEVER invent `0x00000000` or target yourself `{npc_id}`):\n{available_npcs_block}\n\n\
                 AVAILABLE ITEMS IN THIS LOCATION (copy exact hex `0x...` `ref_id`, NEVER invent placeholder slugs):\n{available_items_block}\n\n\
                 MANDATORY COMMUNICATION CONTRACT (PASM-ENFORCED):\n\
                 - Build ONLY YOUR OWN segment of steps up to the boundary of your competence using `execute_action_pipeline`.\n\
                 - ALWAYS use PURE game entity IDs (e.g. `0x000D16E1` copied verbatim from AVAILABLE NPCS above — NEVER human display names and NEVER `{npc_id}`!) for both `steps[*].target` and `next_responsible.entity_id`.\n\
                 - When approaching & talking to another NPC, include BOTH `approach_actor` and `talk_to_npc` (`max_turns: 2` for orders/reports) with their exact `entity_id`.\n\
                 - FAITHFUL RELAY IN `talk_to_npc.question` (ZERO BROKEN TELEPHONE): when addressing a new NPC who was NOT in the previous conversation, write `question` plainly without embellishment — include WHO gave the order, WHAT exact action is required, WHICH specific items/targets, and WHERE so they can act immediately without confusion!\n\
                 - If you delegate or relay an order requiring another NPC to act next, include `next_responsible`: `{{\"entity_type\": \"npc\", \"entity_id\": \"<exact hex ID>\"}}`.\n\
                 - If YOU are the final actor or reporting completion of a finished task, set `next_responsible: null` — the graph terminates automatically. NEVER ping-pong or relay finished-chore reports sideways to random coworkers/guards!\n\
                 - If you need to clean up loose items: when exact `0x...` `ref_id`s are already listed in `metadata` or `AVAILABLE ITEMS`, emit direct `approach_object` + `pickup_item` pairs using each item's exact `0x...` `item_ref_id` (NEVER mix `$found_item_ref_id` with hardcoded `0x...` IDs in the same plan, or both steps may target the same item!). Only use `scan_nearby_items` + `$found_item_ref_id` when exact IDs are unknown. NEVER call `drop_item` after `pickup_item` when cleaning, then `approach_actor` and `talk_to_npc` to report back!\n\
                 - NEVER use `report_to_authority` for non-crime updates; use `talk_to_npc`.\n\
                 - Refer to {protagonist_name} by name (never 'player').\n\
                 {lang_directive}",
                npc_id = npc.id,
            )
        };
        let composed = self.prompt_engine.compose_with_protagonist_and_lang(
            &npc,
            &view,
            scene,
            &sys_dir,
            None,
            Some(&protagonist_name),
            Some(&active_lang),
        );
        let tools = vec![crate::behavior_protocols::execute_action_pipeline_tool_definition()];
        let user_msg = if is_ru {
            format!(
                "Получено сообщение:\n{}\n\nВызови `execute_action_pipeline` со своим участком действий. Используй ЧИСТЫЕ hex ID (например `0x000D0FF5`) для `target` и `next_responsible.entity_id` (или `next_responsible: null`, если на тебе всё заканчивается).",
                handoff_dialogue_summary
            )
        } else {
            format!(
                "Handoff received:\n{}\n\nCall `execute_action_pipeline` now with YOUR segment of the Action Graph. Use PURE game entity IDs (e.g. `0x000D0FF5`) for `target` and `next_responsible.entity_id` (or omit/null `next_responsible` if no further NPC needs to act).",
                handoff_dialogue_summary
            )
        };

        let mut turn_messages: Vec<LlmMessage> = Vec::new();
        let mut confirmed_null_handoff = is_completion_report;
        let mut artifact_obligation_reminded = false;
        for attempt in 1..=4u8 {
            let resp = self
                .llm
                .generate(LlmRequest {
                    npc: npc.clone(),
                    knowledge: view.clone(),
                    scene: scene.clone(),
                    user_message: user_msg.clone(),
                    system_directives: sys_dir.clone(),
                    available_tools: tools.clone(),
                    vision_context: None,
                    history_messages: vec![],
                    turn_messages: turn_messages.clone(),
                    state_augmentation: if attempt == 1 {
                        "PASM HANDOFF CONTRACT: Call `execute_action_pipeline` with valid `steps` AND either `next_responsible: {\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}` (pure hex game ID) or omit/null `next_responsible` to end automatically.".to_string()
                    } else if confirmed_null_handoff {
                        format!(
                            "PASM NULL-HANDOFF CONFIRMATION (attempt {attempt}/4): You previously omitted/nulled `next_responsible`, which terminates the entire multi-agent action graph. Either specify `next_responsible: {{\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}}` if another NPC should act next, OR call `execute_action_pipeline` again with `next_responsible: null` to confirm permanent graph termination."
                        )
                    } else {
                        format!(
                            "PASM CONTRACT CORRECTION (attempt {attempt}/4): Your previous response violated the handoff contract. Call `execute_action_pipeline` with BOTH `next_responsible.entity_type` (\"npc\") and pure game `next_responsible.entity_id` (e.g. \"0x000D0FF5\", NOT a display name), OR omit/null `next_responsible` if the graph ends with you."
                        )
                    },
                    rendered_system_prompt: Some(composed.full_text.clone()),
                    conversation_id: None,
                })
                .await?;

            if let Some(call) = resp
                .tool_calls
                .iter()
                .find(|c| c.name == crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE)
            {
                let self_target_err = call
                    .arguments
                    .get("next_responsible")
                    .and_then(|v| v.get("entity_id"))
                    .and_then(|v| v.as_str())
                    .filter(|eid| eid.trim().eq_ignore_ascii_case(&npc.id))
                    .map(|eid| {
                        format!(
                            "CONTRACT VIOLATION [PASM]: You cannot hand off to YOURSELF ({eid}). Pick another NPC's pure game `entity_id` from the scene list (or omit `next_responsible` if the chain ends with you) and retry `execute_action_pipeline`."
                        )
                    })
                    .or_else(|| {
                        call.arguments
                            .get("steps")
                            .and_then(|v| v.as_array())
                            .and_then(|steps| {
                                steps.iter().find_map(|s| {
                                    let tgt = s.get("target").and_then(|v| v.as_str())?.trim();
                                    if tgt.eq_ignore_ascii_case(&npc.id) {
                                        Some(format!(
                                            "CONTRACT VIOLATION [PASM]: A step targets YOURSELF ({tgt}). Pick another NPC's pure game `entity_id` from the scene list and retry `execute_action_pipeline`."
                                        ))
                                    } else {
                                        None
                                    }
                                })
                            })
                    });
                let (known_actors, known_items, item_hints) =
                    self.collect_known_perception_ids(&npc.id, prior_history);
                let mut unknown_id_violation = false;
                let contract_check = if let Some(err) = self_target_err {
                    Err(err)
                } else {
                    match crate::action_graph::validate_action_pipeline_handoff_contract(
                        &call.arguments,
                    ) {
                        Ok(nr) => match crate::action_graph::validate_action_pipeline_known_ids(
                            &call.arguments,
                            &known_actors,
                            &known_items,
                        ) {
                            Ok(()) => match crate::artifacts::validate_action_pipeline_craft_steps(
                                &call.arguments,
                                &npc.id,
                                &npc.name,
                            ) {
                                Ok(()) => Ok(nr),
                                Err(craft_err) => {
                                    self.debug_cb
                                        .emit(
                                            "artifact:validation_rejected",
                                            serde_json::json!({
                                                "npc_id": npc.id,
                                                "phase": "handoff",
                                                "reason": craft_err,
                                            }),
                                        )
                                        .await;
                                    Err(craft_err)
                                }
                            },
                            Err(id_err) => {
                                unknown_id_violation = true;
                                Err(id_err)
                            }
                        },
                        Err(e) => Err(e),
                    }
                };
                match contract_check
                {
                    Ok(_) => {
                        match crate::action_graph::parse_action_graph_plan(
                            &npc.id,
                            &call.arguments,
                            cascade_depth,
                        ) {
                            Ok(mut plan) => {
                                // M66-2 & M68-2 (journal#1156, #1162, #1180): Privilege-Gated PASM Artifact Obligation Gate.
                                // - When `is_binding_authority == true` (DirectSuperior / InstitutionalSuperior over a crafter),
                                //   enforce a BINDING gate: exit without `craft_custom_item` is blocked unless explicitly
                                //   marked `obligation_status: "impossible_by_lore"`.
                                // - Otherwise (CommercialPeer / Peer / Subordinate), keep the non-binding soft gate where
                                //   `obligation_status: "refused" | "deferred"` exits cleanly on attempt 1.
                                let has_craft_step = plan.nodes.iter().any(|n| {
                                    matches!(
                                        n.action,
                                        crate::action_graph::ActionKind::CraftCustomItem { .. }
                                    )
                                });
                                let impossible_by_lore = plan
                                    .obligation_status
                                    .as_deref()
                                    .map(|s| s == "impossible_by_lore")
                                    .unwrap_or(false);
                                let explicitly_declined = plan
                                    .obligation_status
                                    .as_deref()
                                    .map(|s| matches!(s, "refused" | "deferred" | "impossible_by_lore"))
                                    .unwrap_or(false);
                                if let Some(exp_art) = incoming_expected_artifact
                                    .filter(|v| !v.is_null())
                                {
                                    if is_binding_authority && !has_craft_step && !impossible_by_lore && attempt < 4 {
                                        self.debug_cb
                                            .emit(
                                                "action_graph:artifact_obligation_binding_enforced",
                                                serde_json::json!({
                                                    "root_plan_id": root_plan_id,
                                                    "npc_id": npc.id,
                                                    "actor_name": npc.name,
                                                    "relation": incoming_authority.map(|a| a.relation.as_str()),
                                                    "expected_artifact": exp_art,
                                                    "attempt": attempt,
                                                }),
                                            )
                                            .await;
                                        let catalog_val = crate::personas::npc_crafting_role(
                                            &npc.id,
                                            &npc.name,
                                        )
                                        .map(|role| {
                                            serde_json::to_value(
                                                crate::artifacts::ArtifactCatalog::default_catalog()
                                                    .for_role(role),
                                            )
                                            .unwrap_or(serde_json::Value::Null)
                                        });
                                        turn_messages.push(LlmMessage::Assistant {
                                            content: None,
                                            tool_calls: vec![call.clone()],
                                        });
                                        turn_messages.push(LlmMessage::Tool {
                                            tool_call_id: call.id.clone(),
                                            name: call.name.clone(),
                                            content: serde_json::json!({
                                                "ok": false,
                                                "binding_artifact_obligation": true,
                                                "authority_relation": incoming_authority.map(|a| a.relation.as_str()),
                                                "expected_artifact": exp_art,
                                                "crafting_catalog": catalog_val,
                                                "instruction": "BINDING PASM ARTIFACT OBLIGATION [SUPERIOR AUTHORITY]: Your direct/institutional superior issued a binding `expected_artifact` directive. You CANNOT exit this node with a casual refusal/deferral or without crafting. Call `execute_action_pipeline` NOW including a valid `craft_custom_item` step from `crafting_catalog` (plus `approach_actor` + `transfer_item` if delivering it). Only if the requested item is genuinely impossible by lore may you set `obligation_status: \"impossible_by_lore\"` with `obligation_reason`."
                                            })
                                            .to_string(),
                                        });
                                        continue;
                                    }
                                    if !is_binding_authority
                                        && !has_craft_step
                                        && !explicitly_declined
                                        && !artifact_obligation_reminded
                                        && attempt < 4
                                    {
                                        artifact_obligation_reminded = true;
                                        self.debug_cb
                                            .emit(
                                                "action_graph:artifact_obligation_gate_triggered",
                                                serde_json::json!({
                                                    "root_plan_id": root_plan_id,
                                                    "npc_id": npc.id,
                                                    "actor_name": npc.name,
                                                    "expected_artifact": exp_art,
                                                    "attempt": attempt,
                                                }),
                                            )
                                            .await;
                                        let catalog_val = crate::personas::npc_crafting_role(
                                            &npc.id,
                                            &npc.name,
                                        )
                                        .map(|role| {
                                            serde_json::to_value(
                                                crate::artifacts::ArtifactCatalog::default_catalog()
                                                    .for_role(role),
                                            )
                                            .unwrap_or(serde_json::Value::Null)
                                        });
                                        turn_messages.push(LlmMessage::Assistant {
                                            content: None,
                                            tool_calls: vec![call.clone()],
                                        });
                                        turn_messages.push(LlmMessage::Tool {
                                            tool_call_id: call.id.clone(),
                                            name: call.name.clone(),
                                            content: serde_json::json!({
                                                "ok": false,
                                                "artifact_obligation_check": true,
                                                "expected_artifact": exp_art,
                                                "crafting_catalog": catalog_val,
                                                "instruction": "PASM ARTIFACT EXPECTATION CHECK (neutral, non-coercive): The incoming handoff mentions an expected item/artifact (`expected_artifact` above), but your submitted plan neither creates it (`craft_custom_item`) nor explicitly declines/defers it. Evaluate strictly in character (lore plausibility, your craft limits, relationship/payment terms): (1) If you choose to create the item, call `execute_action_pipeline` again with a `craft_custom_item` step using valid fields from `crafting_catalog` (the created `artifact_id` will automatically be written into `metadata.crafted_artifacts`). (2) If you choose NOT to create it (e.g. lore-impossible, outside your craft, unpaid, or unauthorized), call `execute_action_pipeline` again with `obligation_status: \"refused\"` (or `\"deferred\"`) and a brief in-character `obligation_reason`."
                                            })
                                            .to_string(),
                                        });
                                        continue;
                                    }
                                    if has_craft_step {
                                        self.debug_cb
                                            .emit(
                                                "action_graph:artifact_obligation_fulfilled",
                                                serde_json::json!({
                                                    "root_plan_id": root_plan_id,
                                                    "plan_id": plan.plan_id,
                                                    "npc_id": npc.id,
                                                    "attempt": attempt,
                                                }),
                                            )
                                            .await;
                                    } else if explicitly_declined {
                                        self.debug_cb
                                            .emit(
                                                "action_graph:artifact_obligation_declined",
                                                serde_json::json!({
                                                    "root_plan_id": root_plan_id,
                                                    "plan_id": plan.plan_id,
                                                    "npc_id": npc.id,
                                                    "obligation_status": plan.obligation_status,
                                                    "obligation_reason": plan.obligation_reason,
                                                    "attempt": attempt,
                                                }),
                                            )
                                            .await;
                                    }
                                }

                                let is_self_contained_artifact_resolution = (has_craft_step
                                    || explicitly_declined)
                                    && !plan.nodes.iter().any(|n| {
                                        matches!(
                                            n.action,
                                            crate::action_graph::ActionKind::TalkToNpc { .. }
                                                | crate::action_graph::ActionKind::CallActorOver { .. }
                                        )
                                    });
                                if plan.next_responsible.is_none()
                                    && !confirmed_null_handoff
                                    && !is_self_contained_artifact_resolution
                                    && attempt < 4
                                {
                                    confirmed_null_handoff = true;
                                    self.debug_cb
                                        .emit(
                                            "action_graph:null_handoff_confirm_requested",
                                            serde_json::json!({
                                                "root_plan_id": root_plan_id,
                                                "npc_id": npc.id,
                                                "actor_name": npc.name,
                                                "cascade_depth": cascade_depth,
                                                "nodes_count": plan.nodes.len(),
                                                "attempt": attempt,
                                            }),
                                        )
                                        .await;
                                    turn_messages.push(LlmMessage::Assistant {
                                        content: None,
                                        tool_calls: vec![call.clone()],
                                    });
                                    turn_messages.push(LlmMessage::Tool {
                                        tool_call_id: call.id.clone(),
                                        name: call.name.clone(),
                                        content: serde_json::json!({
                                            "ok": false,
                                            "confirmation_required": true,
                                            "instruction": "PASM EXIT SELF-CHECK: You submitted `execute_action_pipeline` with `next_responsible: null`, which will CLOSE AND TERMINATE this Action Graph after your steps finish. Before closing, verify: (1) Have you included every step/item you intended to handle yourself? (2) Can this Action Graph logically close here, or should you ask someone a clarifying question, report back, or delegate a follow-up step to another NPC (strictly within your own social role & authority — e.g. a servant does not order a Jarl)? If another NPC should act next, call `execute_action_pipeline` again NOW with `next_responsible: {\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}` using their exact hex ID from AVAILABLE NPCS. (3) If everything is complete or you intentionally choose to stop/refuse here, call `execute_action_pipeline` again with `next_responsible: null` to confirm clean termination."
                                        })
                                        .to_string(),
                                    });
                                    continue;
                                }
                                if plan.next_responsible.is_none() && confirmed_null_handoff {
                                    self.debug_cb
                                        .emit(
                                            "action_graph:null_handoff_confirmed",
                                            serde_json::json!({
                                                "root_plan_id": root_plan_id,
                                                "plan_id": plan.plan_id,
                                                "npc_id": npc.id,
                                                "cascade_depth": cascade_depth,
                                                "attempt": attempt,
                                            }),
                                        )
                                        .await;
                                }
                                plan.root_plan_id = Some(root_plan_id.to_string());
                                plan.prior_graph_history = prior_history.to_vec();
                                self.debug_cb
                                    .emit(
                                        "action_graph:handoff_planned",
                                        serde_json::json!({
                                            "root_plan_id": root_plan_id,
                                            "plan_id": plan.plan_id,
                                            "actor_id": npc.id,
                                            "actor_name": npc.name,
                                            "cascade_depth": cascade_depth,
                                            "nodes_count": plan.nodes.len(),
                                            "next_responsible": plan.next_responsible,
                                            "chain_complete": plan.chain_complete,
                                            "attempt": attempt,
                                        }),
                                    )
                                    .await;
                                return Ok(Some(plan));
                            }
                            Err(parse_err) => {
                                let err_msg = format!(
                                    "CONTRACT VIOLATION [PASM]: Action graph validation failed: {parse_err}. Retry `execute_action_pipeline` with valid acyclic steps and valid `next_responsible` contract."
                                );
                                self.debug_cb
                                    .emit(
                                        "action_graph:contract_violation",
                                        serde_json::json!({
                                            "npc_id": npc.id,
                                            "attempt": attempt,
                                            "error": err_msg,
                                            "pasm_retry": true,
                                        }),
                                    )
                                    .await;
                                turn_messages.push(LlmMessage::Assistant {
                                    content: None,
                                    tool_calls: vec![call.clone()],
                                });
                                turn_messages.push(LlmMessage::Tool {
                                    tool_call_id: call.id.clone(),
                                    name: call.name.clone(),
                                    content: serde_json::json!({
                                        "ok": false,
                                        "contract_violation": true,
                                        "instruction": err_msg
                                    })
                                    .to_string(),
                                });
                            }
                        }
                    }
                    Err(contract_err) => {
                        if unknown_id_violation {
                            self.debug_cb
                                .emit(
                                    "action_graph:unknown_id_rejected",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "phase": "handoff_continuation",
                                        "attempt": attempt,
                                        "reason": contract_err,
                                    }),
                                )
                                .await;
                        }
                        self.debug_cb
                            .emit(
                                "action_graph:contract_violation",
                                serde_json::json!({
                                    "npc_id": npc.id,
                                    "attempt": attempt,
                                    "error": contract_err,
                                    "pasm_retry": true,
                                }),
                            )
                            .await;
                        turn_messages.push(LlmMessage::Assistant {
                            content: None,
                            tool_calls: vec![call.clone()],
                        });
                        turn_messages.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: serde_json::json!({
                                "ok": false,
                                "contract_violation": true,
                                "instruction": contract_err,
                                "available_nearby_items": item_hints,
                            })
                            .to_string(),
                        });
                    }
                }
            } else {
                // Agent replied in plain text without calling `execute_action_pipeline` — push PASM correction
                let err_msg = "CONTRACT VIOLATION [PASM]: You did not call `execute_action_pipeline`. You MUST call `execute_action_pipeline` with your steps AND either `next_responsible: {\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}` (pure game ID) or omit/null `next_responsible` if no further NPC needs to act.";
                self.debug_cb
                    .emit(
                        "action_graph:contract_violation",
                        serde_json::json!({
                            "npc_id": npc.id,
                            "attempt": attempt,
                            "error": err_msg,
                            "pasm_retry": true,
                        }),
                    )
                    .await;
                if !resp.reply_text.trim().is_empty() {
                    turn_messages.push(LlmMessage::Assistant {
                        content: Some(resp.reply_text.trim().to_string()),
                        tool_calls: vec![],
                    });
                }
                turn_messages.push(LlmMessage::User {
                    content: err_msg.to_string(),
                });
            }
        }

        Ok(None)
    }

    /// M51-2 (journal#908): Generalized NPC-to-NPC dialogue node for `ActionGraphRunner`,
    /// returning a structured `DialogueOutcomeTag` (`Confirmed`, `Denied`, `ReferredTo`,
    /// `Refused`, `Hostile`, `Neutral`) alongside the full `SocialVerificationOutcome`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_npc_to_npc_dialogue_node(
        &self,
        commit_id: &CommitId,
        asker_id: &EntityId,
        target_id: &EntityId,
        topic: &str,
        question: &str,
        location_id: &EntityId,
        witnesses: &[EntityId],
        current_game_time: f64,
    ) -> DomainResult<(
        crate::behavior_protocols::SocialVerificationOutcome,
        crate::action_graph::DialogueOutcomeTag,
        Option<String>,
    )> {
        self.run_npc_to_npc_dialogue_node_with_turns(
            commit_id,
            asker_id,
            target_id,
            topic,
            question,
            location_id,
            witnesses,
            current_game_time,
            2,
        )
        .await
    }

    /// Runs a `TalkToNpc` Action Graph node with explicit `max_turns` (`2` default for orders/reports,
    /// `3` when a closing reaction is requested; M61-2, journal#1104).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_npc_to_npc_dialogue_node_with_turns(
        &self,
        commit_id: &CommitId,
        asker_id: &EntityId,
        target_id: &EntityId,
        topic: &str,
        question: &str,
        location_id: &EntityId,
        witnesses: &[EntityId],
        current_game_time: f64,
        max_turns: u8,
    ) -> DomainResult<(
        crate::behavior_protocols::SocialVerificationOutcome,
        crate::action_graph::DialogueOutcomeTag,
        Option<String>,
    )> {
        let req = crate::behavior_protocols::SocialVerificationRequest {
            target_npc: target_id.clone(),
            claim_summary: topic.to_string(),
            question_to_ask: question.to_string(),
        };
        let outcome = self
            .handle_npc_verification_dialogue_with_turns(
                commit_id,
                asker_id,
                target_id,
                &req,
                location_id,
                witnesses,
                current_game_time,
                max_turns,
            )
            .await?;
        let (tag, referred) = classify_dialogue_outcome(&outcome.target_reply_line);
        Ok((outcome, tag, referred))
    }

    /// Executes a read-only `ToolKind::Query` MCP tool (journal#160) before the NPC speaks,
    /// returning its JSON observation string and emitting `mcp:query_executed`.
    async fn execute_query_tool(
        &self,
        commit_id: &CommitId,
        npc: &NpcProfile,
        call: &ToolCall,
    ) -> String {
        let result_json = match call.name.as_str() {
            "perceive_surroundings" => match self.live_perception.get_fresh(&npc.id) {
                Some(obs) => {
                    serde_json::to_string(&obs).unwrap_or_else(|_| "{}".to_string())
                }
                None => serde_json::json!({
                    "status": "calm",
                    "detail": "No unusual nearby activity or threats."
                })
                .to_string(),
            },
            crate::behavior_protocols::TOOL_RECORD_PROTAGONIST_INTRODUCTION => {
                let alias = call
                    .arguments
                    .get("alias")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let head_opt = self.kg.head().await.ok().flatten();
                if let Some(rec) = self
                    .process_protagonist_introduction(
                        &npc.id,
                        &npc.name,
                        alias,
                        &npc.current_location,
                        0.0,
                        head_opt.as_ref(),
                        0.0,
                        "mcp_tool",
                    )
                    .await
                {
                    serde_json::json!({
                        "ok": true,
                        "recorded_alias": rec.known_alias,
                        "npc_id": npc.id,
                        "conflicting_aliases": rec.conflicting_aliases,
                    })
                    .to_string()
                } else {
                    serde_json::json!({
                        "ok": false,
                        "error": "invalid_or_empty_alias"
                    })
                    .to_string()
                }
            }
            crate::behavior_protocols::TOOL_INSPECT_MY_INVENTORY => {
                let items = self.live_perception.get_npc_inventory(&npc.id);
                let summary = self
                    .live_perception
                    .format_npc_inventory_summary(&npc.id)
                    .unwrap_or_else(|| "empty".to_string());
                self.debug_cb
                    .emit(
                        "inventory:self_inspected",
                        serde_json::json!({
                            "npc_id": npc.id,
                            "npc_name": npc.name,
                            "items_count": items.len(),
                            "summary": summary,
                        }),
                    )
                    .await;
                serde_json::json!({
                    "ok": true,
                    "npc_id": npc.id,
                    "items_count": items.len(),
                    "items": items,
                    "summary": summary,
                    "note": "If you already hold a crafted item requested by the speaker, deliver it via `execute_action_pipeline` (`approach_actor` -> `transfer_item`) instead of crafting a duplicate."
                })
                .to_string()
            }
            crate::behavior_protocols::TOOL_INSPECT_ITEM_CATALOG => {
                let category_filter = call
                    .arguments
                    .get("category")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty());
                let catalog = crate::artifacts::ArtifactCatalog::default_catalog();
                if let Some(role) = crate::personas::npc_crafting_role(&npc.id, &npc.name) {
                    let mut view = catalog.for_role(role);
                    if let Some(ref cat) = category_filter {
                        view.templates.retain(|t| {
                            serde_json::to_string(&t.category)
                                .unwrap_or_default()
                                .trim_matches('"')
                                .eq_ignore_ascii_case(cat)
                        });
                    }
                    self.debug_cb
                        .emit(
                            "artifact:catalog_queried",
                            serde_json::json!({
                                "npc_id": npc.id,
                                "npc_name": npc.name,
                                "role": role.as_str(),
                                "templates_count": view.templates.len(),
                                "behaviors_count": view.behaviors.len(),
                            }),
                        )
                        .await;
                    serde_json::json!({
                        "ok": true,
                        "role": role.as_str(),
                        "templates": view.templates,
                        "behaviors": view.behaviors,
                        "usage": "Use `craft_custom_item` inside `execute_action_pipeline` with an exact `template_id`, supported `triggers`, and authorized `effects` from above. Then add `approach_actor`('player') + `transfer_item` to hand the crafted item to the player."
                    })
                    .to_string()
                } else {
                    serde_json::json!({
                        "ok": false,
                        "error": "Your character does not have a crafting profession and cannot craft custom artifacts."
                    })
                    .to_string()
                }
            }
            crate::behavior_protocols::TOOL_PLAN_ACTION => {
                let intent = call
                    .arguments
                    .get("intent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("perform world action");
                // M63-1 (journal#1122): Compute exact caller-relative distances sorted nearest-first
                // from THIS calling NPC (using `world_pos_meters` when present).
                let fresh_actors = self.live_perception.list_fresh_relative_to(&npc.id);
                let nearest_actor_id = fresh_actors.first().map(|(o, _)| o.npc_id.clone());
                let nearest_actor_dist_m = fresh_actors
                    .first()
                    .map(|(_, d)| (*d * 10.0).round() / 10.0);
                let caller_auth_snap = self.live_perception.get_authority_snapshot(&npc.id);
                let actors: Vec<serde_json::Value> = fresh_actors
                    .into_iter()
                    .map(|(obs, dist_m)| {
                        let rounded = (dist_m * 10.0).round() / 10.0;
                        let target_auth_snap = self.live_perception.get_authority_snapshot(&obs.npc_id);
                        let assessment = crate::authority::resolve_social_authority(
                            &npc.id,
                            &obs.npc_id,
                            caller_auth_snap.as_ref(),
                            target_auth_snap.as_ref(),
                            Some(&npc),
                            None,
                        );
                        serde_json::json!({
                            "entity_type": "npc",
                            "entity_id": obs.npc_id,
                            "name": obs.npc_name,
                            "distance_meters": rounded,
                            "authority_relation": assessment.relation.as_str(),
                            "can_bind_artifact_obligation": assessment.can_bind_artifact_obligation,
                        })
                    })
                    .collect();
                let (items, total_items_in_scope): (Vec<serde_json::Value>, usize) = self
                    .live_perception
                    .list_fresh()
                    .into_iter()
                    .find(|obs| obs.npc_id.eq_ignore_ascii_case(&npc.id))
                    .map(|obs| {
                        let is_int = obs.is_interior;
                        let mut filtered: Vec<_> = obs
                            .nearby_items
                            .into_iter()
                            .filter(|it| is_int || it.distance_meters <= 15.0)
                            .collect();
                        filtered.sort_by(|a, b| {
                            let a_dyn = a.ref_id.to_ascii_lowercase().starts_with("0xff");
                            let b_dyn = b.ref_id.to_ascii_lowercase().starts_with("0xff");
                            b_dyn.cmp(&a_dyn).then_with(|| {
                                a.distance_meters
                                    .partial_cmp(&b.distance_meters)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                        });
                        let total = filtered.len();
                        // Keep plan_action JSON compact & valid (<= 24 prioritized items; dynamic 0xFF* spawns
                        // are sorted first, then nearest-first from this NPC). Full cell scan via `scan_nearby_items`.
                        let preview = filtered
                            .into_iter()
                            .take(24)
                            .map(|it| {
                                let rounded = (it.distance_meters * 10.0).round() / 10.0;
                                serde_json::json!({
                                    "ref_id": it.ref_id,
                                    "name": it.name,
                                    "item_kind": it.item_kind,
                                    "distance_meters": rounded,
                                })
                            })
                            .collect();
                        (preview, total)
                    })
                    .unwrap_or_default();
                self.debug_cb
                    .emit(
                        "perception:caller_relative_distances_computed",
                        serde_json::json!({
                            "caller_id": npc.id,
                            "tool": "plan_action",
                            "nearest_actor_id": nearest_actor_id,
                            "nearest_actor_dist_m": nearest_actor_dist_m,
                            "actors_count": actors.len(),
                            "items_count": items.len(),
                        }),
                    )
                    .await;
                let crafting_catalog =
                    if let Some(role) = crate::personas::npc_crafting_role(&npc.id, &npc.name) {
                        let view = crate::artifacts::ArtifactCatalog::default_catalog().for_role(role);
                        self.debug_cb
                            .emit(
                                "artifact:catalog_queried",
                                serde_json::json!({
                                    "npc_id": npc.id,
                                    "npc_name": npc.name,
                                    "role": role.as_str(),
                                    "via": "plan_action",
                                    "templates_count": view.templates.len(),
                                    "behaviors_count": view.behaviors.len(),
                                }),
                            )
                            .await;
                        serde_json::to_value(view).ok()
                    } else {
                        None
                    };
                let (player_reachable, player_dist_m, player_reach_reason) = self
                    .live_perception
                    .is_player_physically_reachable(&npc.id);
                let mut plan_obs = serde_json::json!({
                    "ok": true,
                    "intent": intent,
                    "your_own_id_do_not_target_self": npc.id,
                    "player_reachable": player_reachable,
                    "player_distance_meters": player_dist_m.map(|d| (d * 10.0).round() / 10.0),
                    "player_reachability_reason": player_reach_reason,
                    "pasm_action_graph_manual": crate::behavior_protocols::ACTION_GRAPH_PASM_MANUAL,
                    "nearby_actors": actors,
                    "nearby_items": items,
                    "nearby_items_total_in_cell": total_items_in_scope,
                    "next_step": "Now call `execute_action_pipeline` following the exact schema and mandatory `next_responsible` contract above. `nearby_actors` and `nearby_items` are sorted NEAREST-FIRST from YOU (`distance_meters` = distance from YOUR position) — prefer the closest suitable guard/NPC instead of walking across the hall. IMPORTANT: Populate optional `metadata` ONLY with descriptive WORLD OBJECTS/ITEMS (`ref_id`, `name`, `description`, `purpose`) — NEVER put subjects/NPCs or routing fields (`target_cleaner`, `messenger`, `assignee`, `next_actor`) in `metadata`."
                });
                if let (Some(obj), Some(cat)) = (plan_obs.as_object_mut(), crafting_catalog) {
                    obj.insert("crafting_catalog".into(), cat);
                }
                let my_inv = self.live_perception.get_npc_inventory(&npc.id);
                if !my_inv.is_empty()
                    && let Some(obj) = plan_obs.as_object_mut()
                {
                    obj.insert(
                        "my_inventory".into(),
                        serde_json::to_value(&my_inv).unwrap_or(serde_json::Value::Null),
                    );
                }
                plan_obs.to_string()
            }
            crate::behavior_protocols::TOOL_SCAN_NEARBY_ACTORS => {
                let radius = call
                    .arguments
                    .get("radius_meters")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(25.0) as f32;
                let fresh_actors = self.live_perception.list_fresh_relative_to(&npc.id);
                let actors: Vec<serde_json::Value> = fresh_actors
                    .into_iter()
                    .filter(|(_, dist_m)| *dist_m <= radius)
                    .map(|(obs, dist_m)| {
                        let rounded = (dist_m * 10.0).round() / 10.0;
                        serde_json::json!({
                            "id": obs.npc_id,
                            "name": obs.npc_name,
                            "location_id": obs.location_id,
                            "distance_meters": rounded,
                            "within_conversation_range": dist_m <= 2.5,
                            "in_combat": obs.npc_in_combat,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "nearby_actors": actors,
                    "count": actors.len(),
                })
                .to_string()
            }
            crate::behavior_protocols::TOOL_SCAN_NEARBY_ITEMS => {
                let radius = call
                    .arguments
                    .get("radius_meters")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(15.0) as f32;
                let actor_obs = self.live_perception.get_fresh(&npc.id);
                let is_int = actor_obs.as_ref().is_some_and(|o| o.is_interior);
                let mut items: Vec<serde_json::Value> = actor_obs
                    .map(|obs| obs.nearby_items)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|item| is_int || item.distance_meters <= radius)
                    .map(|item| {
                        serde_json::json!({
                            "ref_id": item.ref_id,
                            "name": item.name,
                            "item_kind": item.item_kind,
                            "distance_meters": item.distance_meters,
                            "within_pickup_range": item.distance_meters <= 2.5,
                        })
                    })
                    .collect();
                // Fallback: if this specific NPC's snapshot had no items, check any fresh snapshot
                // in the same location (handles freshly spawned or shared-room ground items).
                if items.is_empty() {
                    let my_loc = self
                        .live_perception
                        .get_fresh(&npc.id)
                        .map(|o| o.location_id)
                        .unwrap_or_else(|| npc.current_location.clone());
                    for obs in self.live_perception.list_fresh() {
                        if obs.location_id.eq_ignore_ascii_case(&my_loc)
                            && !obs.nearby_items.is_empty()
                        {
                            let obs_int = obs.is_interior;
                            items = obs
                                .nearby_items
                                .into_iter()
                                .filter(|item| obs_int || item.distance_meters <= radius)
                                .map(|item| {
                                    serde_json::json!({
                                        "ref_id": item.ref_id,
                                        "name": item.name,
                                        "item_kind": item.item_kind,
                                        "distance_meters": item.distance_meters,
                                        "within_pickup_range": item.distance_meters <= 2.5,
                                    })
                                })
                                .collect();
                            break;
                        }
                    }
                }
                serde_json::json!({
                    "nearby_items": items,
                    "count": items.len(),
                    "scope": if is_int { "full_interior_cell" } else { "exterior_15m" },
                })
                .to_string()
            }
            "get_relationship" => {
                let target = call
                    .arguments
                    .get("target")
                    .and_then(|v| v.as_str())
                    .unwrap_or("player");
                match self.kg.get_relationship(commit_id, &npc.id, target).await {
                    Ok(edge) => {
                        self.debug_cb
                            .emit(
                                "relationship:queried",
                                serde_json::json!({
                                    "npc_id": npc.id,
                                    "target_id": edge.target_id,
                                    "target_name": edge.target_name,
                                    "score": edge.score,
                                    "tier": edge.tier.as_str(),
                                }),
                            )
                            .await;
                        serde_json::json!({
                            "target_id": edge.target_id,
                            "target_name": edge.target_name,
                            "score": edge.score,
                            "tier": edge.tier.as_str(),
                            "reasons": edge.reasons,
                        })
                        .to_string()
                    }
                    Err(err) => serde_json::json!({
                        "ok": false,
                        "error": err.to_string()
                    })
                    .to_string(),
                }
            }
            "list_callbacks" => {
                let items = self.callback_scheduler.list_for_npc(&npc.id);
                serde_json::json!({
                    "npc_id": npc.id,
                    "active_callbacks": items,
                })
                .to_string()
            }
            other => serde_json::json!({
                "ok": false,
                "error": format!("query tool '{other}' is not wired yet")
            })
            .to_string(),
        };

        self.debug_cb
            .emit(
                "mcp:query_executed",
                serde_json::json!({
                    "npc_id": npc.id,
                    "tool": call.name,
                    "args": call.arguments,
                    "result_len": result_json.len(),
                }),
            )
            .await;

        result_json
    }

    /// Executes `adjust_relationship` natively in Domain Core with P-4 Gatekeeper clamping
    /// (`[-MAX_TURN_RELATIONSHIP_DELTA, +MAX_TURN_RELATIONSHIP_DELTA]`, restricted strictly
    /// to `source == npc.id`), emitting `relationship:adjusted` (journal#159).
    async fn execute_adjust_relationship(
        &self,
        commit_id: &CommitId,
        npc: &NpcProfile,
        game_time: f64,
        call: &ToolCall,
    ) -> (Option<GraphDelta>, serde_json::Value) {
        let target_arg = call
            .arguments
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or("player");
        let raw_delta = call
            .arguments
            .get("delta")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as f32;
        let reason = call
            .arguments
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("Dialogue interaction")
            .to_string();

        let clamped_delta =
            raw_delta.clamp(-MAX_TURN_RELATIONSHIP_DELTA, MAX_TURN_RELATIONSHIP_DELTA);
        let was_clamped = (clamped_delta - raw_delta).abs() > f32::EPSILON;

        let existing = self
            .kg
            .get_relationship(commit_id, &npc.id, target_arg)
            .await
            .ok();
        let canonical_target = existing
            .as_ref()
            .map(|e| e.target_id.clone())
            .unwrap_or_else(|| target_arg.to_string());
        let old_score = existing.as_ref().map(|e| e.score).unwrap_or(0.0);
        let new_score = (old_score + clamped_delta).clamp(-100.0, 100.0);
        let new_tier = RelationshipTier::from_score(new_score);

        self.debug_cb
            .emit(
                "relationship:adjusted",
                serde_json::json!({
                    "source": npc.id,
                    "target": canonical_target,
                    "old_score": old_score,
                    "new_score": new_score,
                    "tier": new_tier.as_str(),
                    "clamped": was_clamped,
                    "via": "mcp_tool",
                    "reason": reason,
                }),
            )
            .await;

        let delta = GraphDelta::AdjustDirectedRelationship {
            source_npc_id: npc.id.clone(),
            target_id: canonical_target.clone(),
            delta: clamped_delta,
            reason,
            game_time,
        };
        let obs = serde_json::json!({
            "ok": true,
            "target": canonical_target,
            "old_score": old_score,
            "new_score": new_score,
            "tier": new_tier.as_str(),
            "clamped": was_clamped,
        });
        (Some(delta), obs)
    }

    /// Executes `schedule_callback` natively in Domain Core (journal#158) and emits
    /// `scheduler:callback_scheduled`.
    async fn execute_schedule_callback(
        &self,
        commit_id: &CommitId,
        npc: &NpcProfile,
        game_time: f64,
        call: &ToolCall,
    ) -> serde_json::Value {
        let label = call
            .arguments
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("reminder")
            .to_string();
        let delay_or_interval = call
            .arguments
            .get("delay_or_interval")
            .and_then(|v| v.as_f64())
            .unwrap_or(300.0);
        let clock_mode = match call
            .arguments
            .get("clock_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("real_time_secs")
        {
            "game_time_hours" => CallbackClockMode::GameTimeHours,
            _ => CallbackClockMode::RealTimeSecs,
        };
        let recurring = call
            .arguments
            .get("recurring")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason = call
            .arguments
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("Check in with the player")
            .to_string();
        let max_triggers = call
            .arguments
            .get("max_triggers")
            .and_then(|v| v.as_u64())
            .unwrap_or(if recurring { 3 } else { 1 }) as u32;
        let guards = CallbackGuards {
            only_if_idle_secs: call
                .arguments
                .get("only_if_idle_secs")
                .and_then(|v| v.as_u64()),
            only_if_player_near_meters: call
                .arguments
                .get("only_if_player_near_meters")
                .and_then(|v| v.as_f64())
                .map(|v| v as f32),
            only_if_not_in_combat: call
                .arguments
                .get("only_if_not_in_combat")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
        };

        let req = ScheduleCallbackRequest {
            npc_id: npc.id.clone(),
            label,
            clock_mode,
            delay_or_interval,
            recurring,
            reason,
            guards,
            max_triggers,
        };

        match self
            .callback_scheduler
            .schedule(req, current_wall_ms(), game_time, commit_id)
        {
            Ok(cb) => {
                self.debug_cb
                    .emit(
                        "scheduler:callback_scheduled",
                        serde_json::to_value(&cb).unwrap_or_default(),
                    )
                    .await;
                serde_json::json!({
                    "ok": true,
                    "callback": cb,
                })
            }
            Err(err) => serde_json::json!({
                "ok": false,
                "error": err.to_string(),
            }),
        }
    }

    /// Executes `cancel_callback` natively in Domain Core (journal#158) and emits
    /// `scheduler:callback_cancelled`.
    async fn execute_cancel_callback(
        &self,
        npc: &NpcProfile,
        call: &ToolCall,
    ) -> serde_json::Value {
        let needle = call
            .arguments
            .get("id_or_label")
            .or_else(|| call.arguments.get("label"))
            .or_else(|| call.arguments.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        match self.callback_scheduler.cancel(&npc.id, needle) {
            Some(cb) => {
                self.debug_cb
                    .emit(
                        "scheduler:callback_cancelled",
                        serde_json::json!({
                            "id": cb.id,
                            "npc_id": cb.npc_id,
                            "label": cb.label,
                            "reason": "agent_cancelled",
                        }),
                    )
                    .await;
                serde_json::json!({
                    "ok": true,
                    "cancelled_id": cb.id,
                    "label": cb.label,
                })
            }
            None => serde_json::json!({
                "ok": false,
                "error": format!("no active callback matching '{needle}'"),
            }),
        }
    }

    /// Evaluates due scheduled callbacks at `(now_wall_ms, current_game_time)` using Zero-LLM
    /// Layer-1 guards and `INV-4` death gating, waking the LLM ONLY for callbacks that pass all guards.
    pub async fn tick_scheduler(
        &self,
        commit_id: &CommitId,
        now_wall_ms: u64,
        current_game_time: f64,
    ) -> DomainResult<(CommitId, Vec<GameCommand>)> {
        let is_player_dead = self.kg.is_player_dead(commit_id).await.unwrap_or(false);
        let active = self.callback_scheduler.list_all();
        let mut dead_npcs = HashSet::new();
        for cb in &active {
            if let Ok(Some(npc)) = self.kg.get_npc(commit_id, &cb.npc_id).await
                && npc.is_dead
            {
                dead_npcs.insert(cb.npc_id.clone());
            }
        }

        let tick = self.callback_scheduler.evaluate_due(
            now_wall_ms,
            current_game_time,
            &self.live_perception,
            is_player_dead,
            &dead_npcs,
        );

        for cb in tick.cancelled_dead {
            self.debug_cb
                .emit(
                    "scheduler:callback_cancelled",
                    serde_json::json!({
                        "id": cb.id,
                        "npc_id": cb.npc_id,
                        "label": cb.label,
                        "reason": if is_player_dead { "player_dead" } else { "npc_dead" },
                    }),
                )
                .await;
        }

        for (cb, guard_reason) in tick.skipped_guards {
            self.debug_cb
                .emit(
                    "scheduler:callback_skipped_guard",
                    serde_json::json!({
                        "id": cb.id,
                        "npc_id": cb.npc_id,
                        "label": cb.label,
                        "guard_reason": guard_reason,
                    }),
                )
                .await;
        }

        let mut head = commit_id.clone();
        let mut all_commands = Vec::new();
        for cb in tick.fired {
            self.debug_cb
                .emit(
                    "scheduler:callback_fired",
                    serde_json::json!({
                        "id": cb.id,
                        "npc_id": cb.npc_id,
                        "label": cb.label,
                        "reason": cb.reason,
                        "triggers_fired": cb.triggers_fired,
                    }),
                )
                .await;
            let outcome = self
                .handle_proactive_callback(&head, &cb, current_game_time)
                .await?;
            head = outcome.new_commit_id;
            all_commands.extend(outcome.commands);
        }

        Ok((head, all_commands))
    }

    /// Wakes an NPC agent in PASM `DialoguePhase::ProactiveCallback` when one of its own
    /// scheduled callbacks fires and passes all Zero-LLM Layer-1 guards (journal#158).
    pub async fn handle_proactive_callback(
        &self,
        commit_id: &CommitId,
        cb: &ScheduledCallback,
        current_game_time: f64,
    ) -> DomainResult<TurnOutcome> {
        let npc = self
            .kg
            .get_npc(commit_id, &cb.npc_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(cb.npc_id.clone()))?;
        self.guard_alive_for_ai(commit_id, &npc, "proactive_callback")
            .await?;

        let live_obs = self.live_perception.get_fresh(&cb.npc_id);
        let location_id = live_obs
            .as_ref()
            .map(|o| o.location_id.clone())
            .unwrap_or_else(|| npc.current_location.clone());
        let scene = SceneContext {
            location_id,
            weather: None,
            game_time_hours: current_game_time,
            player_activity: None,
            npc_activity: live_obs.as_ref().and_then(|o| o.npc_activity.clone()),
            nearby_npcs: live_obs
                .as_ref()
                .map(|o| o.nearby_living_npcs.clone())
                .unwrap_or_default(),
            nearby_items: vec![],
        };

        let knowledge = self
            .kg
            .query_for_npc(commit_id, &cb.npc_id, current_game_time)
            .await?;
        let eligible_tools = self.mcp.eligible_tools(&npc, &scene);
        let anomaly_tag = live_obs.as_ref().and_then(format_anomaly_tag);

        let (phase, state_augmentation) = self.dialogue_fsm.begin_proactive_callback(
            &cb.npc_id,
            &cb.reason,
            anomaly_tag.as_deref(),
        );
        let fsm_snapshot = self.dialogue_fsm.state_for(&cb.npc_id);
        self.debug_cb
            .emit(
                "dialogue:fsm_augmented",
                serde_json::json!({
                    "npc_id": npc.id,
                    "step": 1,
                    "phase": phase.as_str(),
                    "turn_count": fsm_snapshot.turn_count,
                    "augmentation_len": state_augmentation.len(),
                }),
            )
            .await;

        let protagonist_name = self.protagonist_name_for_npc(&npc.id);
        let active_lang = self.language_tracker.effective().effective_code;
        let proactive_directives = if active_lang.eq_ignore_ascii_case("ru") {
            "Произнеси короткую естественную реплику в образе по своему напоминанию."
        } else {
            "Initiate a brief, natural in-character remark based on your scheduled reminder."
        };
        let rendered_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
            &npc,
            &knowledge,
            &scene,
            proactive_directives,
            anomaly_tag.as_deref(),
            Some(&protagonist_name),
            Some(&active_lang),
        );
        self.debug_cb
            .emit(
                "prompt:composed",
                serde_json::json!({
                    "npc_id": npc.id,
                    "block_count": rendered_prompt.blocks.len(),
                    "block_ids": rendered_prompt.blocks.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
                    "char_len": rendered_prompt.full_text.len(),
                }),
            )
            .await;

        let model = self.llm.active_model();
        let active_node_ids: Vec<EntityId> =
            knowledge.nodes.iter().map(|n| n.id.clone()).collect();
        let prompt_blocks = rendered_prompt.blocks.clone();
        let prompt_full_text = rendered_prompt.full_text.clone();
        let state_aug_for_trace = state_augmentation.clone();

        let req = LlmRequest {
            npc: npc.clone(),
            knowledge,
            scene: scene.clone(),
            user_message: format!(
                "[SCHEDULED CALLBACK '{}' FIRED]: {}",
                cb.label, cb.reason
            ),
            system_directives: proactive_directives.into(),
            available_tools: eligible_tools,
            vision_context: None,
            history_messages: self.npc_sessions.build_history_messages(&npc.id),
            turn_messages: vec![],
            state_augmentation,
            rendered_system_prompt: Some(rendered_prompt.full_text),
            conversation_id: self
                .npc_sessions
                .get_thread(&npc.id)
                .map(|t| t.conversation_id),
        };

        let llm_resp = self.invoke_llm(req, &npc.id).await?;
        let (prompt_tokens, completion_tokens, estimated_usd) = llm_resp
            .usage
            .as_ref()
            .map(|u| (u.prompt_tokens, u.completion_tokens, estimate_cost_usd(&model, u)))
            .unwrap_or((0, 0, 0.0));
        let reply_text = if llm_resp.reply_text.trim().is_empty() {
            "...".to_string()
        } else {
            self.sanitize_and_normalize_spoken(llm_resp.reply_text.trim())
        };
        self.dialogue_fsm.complete_turn(&cb.npc_id);

        let voice_profile = self.resolve_live_voice_profile(&npc);
        let tts_res = self.tts.synthesize(&reply_text, &voice_profile).await?;
        let commands = vec![GameCommand::NpcSpeak {
            npc_id: npc.id.clone(),
            text: reply_text.clone(),
            audio_path: tts_res.audio_path,
            duration_ms: tts_res.duration_ms,
            voice_profile: Some(tts_res.voice_profile),
            listener_npc_id: None,
        }];

        let turn_id = format!("cb_turn_{}", Uuid::new_v4());
        let deltas = vec![
            GraphDelta::UpsertNode(GraphNode {
                id: turn_id.clone(),
                kind: NodeKind::Event,
                label: "proactive_callback_turn".into(),
                summary: format!("[Callback:{}] {}: {}", cb.label, npc.name, reply_text),
                game_time: current_game_time,
                metadata: HashMap::new(),
            }),
            GraphDelta::GrantAcl(AclGrant {
                node_id: turn_id,
                scope: AclScope::Npc(npc.id.clone()),
                known_since_game_time: current_game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(crate::EpistemicProvenance::SawFirsthand),
            }),
        ];
        let next_commit = self
            .kg
            .append_commit(
                commit_id,
                current_game_time,
                format!("Proactive callback '{}' for {}", cb.label, npc.name),
                None,
                deltas,
            )
            .await?;

        self.record_trace(DialogueTraceRecord {
            id: format!("tr_{}", Uuid::new_v4().simple()),
            timestamp_ms: current_wall_ms(),
            commit_id: next_commit.clone(),
            game_time: current_game_time,
            npc_id: npc.id.clone(),
            npc_name: npc.name.clone(),
            kind: DialogueTraceKind::ProactiveCallback,
            input_text: format!("[Callback '{}'] {}", cb.label, cb.reason),
            reply_text: reply_text.clone(),
            rendered_system_prompt: prompt_full_text,
            prompt_blocks,
            pasm_steps: vec![DialogueStepTrace {
                step: 1,
                phase: phase.as_str().into(),
                state_augmentation: state_aug_for_trace,
                tool_calls: llm_resp.tool_calls.iter().map(|c| c.name.clone()).collect(),
                reply_excerpt: reply_text.chars().take(160).collect(),
            }],
            active_node_ids,
            model,
            prompt_tokens,
            completion_tokens,
            estimated_usd,
        })
        .await;

        Ok(TurnOutcome {
            new_commit_id: next_commit,
            npc_id: npc.id.clone(),
            reply_text,
            commands,
            used_prewarm: false,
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
        self.callback_scheduler
            .record_interaction(npc_id, current_wall_ms());

        // 1. M41-1 (journal#754): Unconditionally query a fresh ACL-filtered Knowledge Graph
        // subgraph before EVERY NPC reply (never serve stale cached KG knowledge across
        // game_time advances or mid-conversation commits).
        let cached = self
            .prewarm_cache
            .write()
            .ok()
            .and_then(|mut c| c.remove(npc_id))
            .filter(|ctx| &ctx.commit_id == commit_id);

        let (used_prewarm, npc, eligible_tools) = match cached {
            Some(ctx) => {
                self.guard_alive_for_ai(commit_id, &ctx.npc, "player_input")
                    .await?;
                (true, ctx.npc, ctx.eligible_tools)
            }
            None => {
                let npc = self
                    .kg
                    .get_npc(commit_id, npc_id)
                    .await?
                    .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
                self.guard_alive_for_ai(commit_id, &npc, "player_input")
                    .await?;
                let eligible_tools = self.mcp.eligible_tools(&npc, scene);
                (false, npc, eligible_tools)
            }
        };

        let knowledge = self
            .kg
            .query_for_npc(commit_id, npc_id, scene.game_time_hours)
            .await?;
        self.dialogue_fsm
            .record_kg_refresh(npc_id, commit_id, knowledge.nodes.len());
        let lane_label = if self.live_llm.is_some() {
            "live_realtime"
        } else {
            "standard"
        };
        self.debug_cb
            .emit(
                "dialogue:kg_refreshed_pre_reply",
                serde_json::json!({
                    "npc_id": npc_id,
                    "commit_id": commit_id,
                    "nodes_count": knowledge.nodes.len(),
                    "lane": lane_label,
                }),
            )
            .await;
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

        // 2. Optional VisionPort description.
        let vision_context = match &self.vision {
            Some(v) => v.capture_scene_description(scene).await?,
            None => None,
        };

        // 3. Build prompt according to input mode (Speech vs Action-Narration Interact).
        let is_guard = is_hold_guard(&npc);
        // M56-2 (journal#996, journal#1000): Multi-tag epistemic perception of player speech
        // grounded in THIS NPC's own ACL-filtered KG (`INV-1`), social role, and trust.
        let epistemic_assessment =
            crate::classify_player_utterance(text, &npc, &knowledge, is_guard);
        let epistemic_prompt_block = epistemic_assessment.to_prompt_block();
        self.debug_cb
            .emit(
                "epistemic:utterance_classified",
                serde_json::json!({
                    "npc_id": npc.id,
                    "tags": epistemic_assessment.tag_strings(),
                    "certainty": epistemic_assessment.certainty,
                    "corroborated_count": epistemic_assessment.corroborating_node_ids.len(),
                }),
            )
            .await;
        let (user_message, mode_directive) = match mode {
            InputMode::Speech => (
                text.to_string(),
                if is_guard {
                    "You are a vivid, hardened medieval Skyrim Hold Guard with a sharp tongue and real personality. Respect your epistemic boundary for unseen distant news, while speaking freely with Tamriel folklore, rough barracks humor, and strong opinions. \
                     - To law-abiding Skyrim citizens — INCLUDING travelers reporting urgent news, dragon sightings, escaping Helgen, or speaking to the Jarl: be gruff, grounded, and natural (1-3 spoken sentences; react with vigilance, shock, or dry skepticism). NEVER treat news, warnings, or lore talk as a crime, rumor-mongering, or riot incitement — call NO hostile tools for them! NEVER give sterile dead-end brush-offs ('держи себя в руках', 'будь спокоен', 'всё спокойно') and NEVER tack a robotic follow-up question onto every reply. \
                     - ONLY if the speaker explicitly insults you/the guards/the Jarl directly to your face, explicitly threatens violence against people here, or confesses to murder/theft/regicide: \
                       ZERO political correctness, ZERO bureaucratic lines like 'ты задержан по закону Вайтрана' or 'я вынужден ухудшить отношения'. \
                       React with raw medieval grit and execute tools SILENTLY without narrating them aloud: \
                       (1) call `adjust_relationship` (-10 to -15); \
                       (2) call `report_crime` (60-150 gold for direct insults, 500-1000 gold + violent=true for violent threats or murder confession); \
                       (3) call `attack_target(target_id=\"player\")` ONLY on direct violent threats or murder/regicide confession."
                } else {
                    "You are a vivid, flawed, opinionated living resident of Skyrim — NEVER a polite AI assistant, therapist, or tour guide. \
                     - NATURAL SPEECH: Speak in 1-3 punchy, human spoken sentences true to your character card. NEVER kill a scene with sterile filler ('держи себя в руках', 'будь спокоен', 'могу я чем-то помочь?'), and NEVER force a generic follow-up question at the end of every reply. React emotionally and concretely to what the player actually says. \
                     - SILENT CONSEQUENCES (NEVER NARRATE TOOLS ALOUD): If the player insults you, your city, the Jarl, or threatens violence, express anger or disgust strictly in-character while silently calling `adjust_relationship` (-5 to -15), `report_crime` (when warranted), or `attack_target(target_id=\"player\")` on lethal threats."
                },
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

        // Option B Layer 2 (journal#109): 0 extra LLM tokens in calm state;
        // compact ~15-token `[LIVE: ...]` micro-tag ONLY during anomalous sensory states.
        let anomaly_tag = self
            .live_perception
            .get_fresh(npc_id)
            .and_then(|live_obs| format_anomaly_tag(&live_obs));

        let mut system_directives = mode_directive.to_string();
        if let Some(ref tag) = anomaly_tag {
            system_directives.push(' ');
            system_directives.push_str(tag);
        }
        // M67-1 (journal#1169, INV-3): Inject live verified NPC inventory when synced from game
        // (e.g. after player places requested crafting components into the NPC's inventory).
        if let Some(inv_summary) = self.live_perception.format_npc_inventory_summary(&npc.id) {
            system_directives.push_str(&format!(
                " [MY VERIFIED INVENTORY (INV-3 — items currently in your possession): {inv_summary}]"
            ));
        }

        // 4. Generalized Multi-Step PASM Communication Iteration + Bounded Agentic Tool Loop
        //    ([Pre-Speech Query Tools] -> Speak -> [Post-Speech ActionDecision Tools])
        //    (journal#146, journal#148, journal#150, journal#160, journal#161, INV-3: zero text/regex parsing!).
        let budget = self.token_budget.get();
        let (knowledge, dropped_nodes) = trim_knowledge_nodes(&knowledge, budget.max_context_chars);
        if dropped_nodes > 0 {
            self.debug_cb
                .emit(
                    "budget:context_compacted",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "kind": "knowledge_nodes",
                        "dropped_count": dropped_nodes,
                        "max_context_chars": budget.max_context_chars,
                    }),
                )
                .await;
        }

        // M71-2 + M73-2 (journal#1132, #1134, #1208, #1223, INV-1): Deterministic self-introduction
        // capture (with hearing-radius eavesdropping & SettlementTier gating), BlastRadius rumored
        // alias hydration (non-collapsed), and relationship-tiered social stance injection.
        let active_lang = self.language_tracker.effective().effective_code;
        let is_ru = active_lang.eq_ignore_ascii_case("ru");
        let protagonist_notoriety = knowledge
            .reputation
            .as_ref()
            .map(|r| r.global.abs().max(r.local.abs()) / 100.0)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        if matches!(mode, InputMode::Speech)
            && let Some(intro_alias) = crate::acquaintance::extract_self_introduction_alias(text)
        {
            let _ = self
                .process_protagonist_introduction(
                    &npc.id,
                    &npc.name,
                    &intro_alias,
                    &scene.location_id,
                    scene.game_time_hours,
                    Some(commit_id),
                    protagonist_notoriety,
                    "speech_extractor",
                )
                .await;
        }
        self.hydrate_rumored_aliases_from_knowledge(&npc.id, &knowledge, scene.game_time_hours)
            .await;
        let stance_block = self
            .acquaintance
            .format_stance_prompt_block(&npc.id, npc.player_relationship, is_ru);
        system_directives.push('\n');
        system_directives.push_str(&stance_block);

        let protagonist_name = self.protagonist_name_for_npc(&npc.id);
        let rendered_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
            &npc,
            &knowledge,
            scene,
            &system_directives,
            anomaly_tag.as_deref(),
            Some(&protagonist_name),
            Some(&active_lang),
        );
        self.debug_cb
            .emit(
                "prompt:composed",
                serde_json::json!({
                    "npc_id": npc.id,
                    "block_count": rendered_prompt.blocks.len(),
                    "block_ids": rendered_prompt.blocks.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
                    "char_len": rendered_prompt.full_text.len(),
                }),
            )
            .await;

        // Internal runaway-loop safety fuse (user directive: no artificial 4-6 step throttle on PASM tool loops).
        const SAFETY_MAX_ITERATION_STEPS: usize = 30;
        let max_iteration_steps = SAFETY_MAX_ITERATION_STEPS;
        let (mut current_phase, mut state_augmentation) =
            self.dialogue_fsm
                .begin_turn(npc_id, anomaly_tag.as_deref(), None);

        let tool_kinds: HashMap<String, ToolKind> = eligible_tools
            .iter()
            .map(|t| (t.name.clone(), t.kind))
            .collect();
        let action_tool_names: Vec<String> = eligible_tools
            .iter()
            .filter(|t| t.kind == ToolKind::Action)
            .map(|t| t.name.clone())
            .collect();

        let is_query_tool = |name: &str| -> bool {
            tool_kinds.get(name).copied() == Some(ToolKind::Query)
                || matches!(
                    name,
                    "perceive_surroundings" | "get_relationship" | "list_callbacks"
                )
        };

        // M24-2 (journal#466): Durable per-NPC agent session (`npc_id -> conversation_id`).
        let (npc_thread, session_resumed) =
            self.npc_sessions
                .get_or_create_thread(npc_id, commit_id, scene.game_time_hours);
        let conversation_id = npc_thread.conversation_id.clone();
        if session_resumed && npc_thread.total_turns_recorded > 0 {
            self.debug_cb
                .emit(
                    "npc_session:resumed",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "conversation_id": conversation_id,
                        "turn_count": npc_thread.total_turns_recorded,
                        "compaction_count": npc_thread.compaction_count,
                    }),
                )
                .await;
        }

        let history_messages: Vec<LlmMessage> = self.npc_sessions.build_history_messages(npc_id);
        let mut turn_messages: Vec<LlmMessage> = Vec::new();
        let mut commands: Vec<GameCommand> = Vec::new();
        let mut directed_relationship_deltas: Vec<GraphDelta> = Vec::new();
        let mut spoken_reply: Option<String> = None;
        let mut native_audio: Option<(String, u64)> = None;
        let mut executed_tool_keys: HashSet<String> = HashSet::new();
        let mut confirmed_null_handoff: bool = false;
        let mut executed_side_effect_tools: usize = 0;
        let mut relationship_delta: Option<f32> = None;
        let mut new_trait: Option<String> = None;
        let mut pasm_steps_trace: Vec<DialogueStepTrace> = Vec::new();
        let mut trace_prompt_tokens: u64 = 0;
        let mut trace_completion_tokens: u64 = 0;
        let mut trace_estimated_usd: f64 = 0.0;
        let trace_model = self.llm.active_model();
        let active_node_ids: Vec<EntityId> =
            knowledge.nodes.iter().map(|n| n.id.clone()).collect();

        for step in 1..=max_iteration_steps {
            let has_plan_action_obs = turn_messages.iter().any(|m| {
                matches!(
                    m,
                    LlmMessage::Tool { name, .. }
                        if name == crate::behavior_protocols::TOOL_PLAN_ACTION
                            || name == crate::behavior_protocols::TOOL_INSPECT_ITEM_CATALOG
                )
            });
            let effective_turn_budget = if has_plan_action_obs {
                budget.max_context_chars.max(16_000)
            } else {
                budget.max_context_chars
            };
            let (compacted_msgs, dropped_msgs) =
                compact_turn_messages(&turn_messages, effective_turn_budget);
            if dropped_msgs > 0 {
                turn_messages = compacted_msgs;
                self.debug_cb
                    .emit(
                        "budget:context_compacted",
                        serde_json::json!({
                            "npc_id": npc.id,
                            "kind": "turn_messages",
                            "step": step,
                            "dropped_count": dropped_msgs,
                            "max_context_chars": budget.max_context_chars,
                        }),
                    )
                    .await;
            }
            let fsm_snapshot = self.dialogue_fsm.state_for(npc_id);
            self.debug_cb
                .emit(
                    "dialogue:fsm_augmented",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "step": step,
                        "phase": current_phase.as_str(),
                        "turn_count": fsm_snapshot.turn_count,
                        "augmentation_len": state_augmentation.len(),
                    }),
                )
                .await;

            // M24-2 (journal#443): In ActionDecision, expose ONLY ToolKind::Action tools in OpenAI
            // `tools` so the tool array matches `eligible_tools` in the PASM augmentation 100%.
            let step_tools: Vec<ToolDefinition> = if current_phase == DialoguePhase::ActionDecision {
                eligible_tools
                    .iter()
                    .filter(|t| t.kind == ToolKind::Action)
                    .cloned()
                    .collect()
            } else {
                eligible_tools.clone()
            };

            let word_of_mouth_directive = crate::WORD_OF_MOUTH_DISCRETION_DIRECTIVE;
            let step_state_augmentation = if is_guard {
                format!(
                    "{state_augmentation}\n{epistemic_prompt_block}\n{word_of_mouth_directive}\n[HOLD GUARD DOCTRINE — EVERY TURN]: Normal & lively with law-abiding citizens (including travelers bringing warnings/news like dragon attacks or escaping Helgen — NEVER call `report_crime` or `attack_target` for informational reports or warnings!). ONLY against someone who directly insults you/the Jarl to your face, explicitly threatens violence against people here, or confesses murder/theft: ZERO politeness, react with raw medieval grit, and invoke `adjust_relationship` (-10..-15), `report_crime`, and (for violent threats/murder) `attack_target(target_id=\"player\")`."
                )
            } else {
                format!(
                    "{state_augmentation}\n{epistemic_prompt_block}\n{word_of_mouth_directive}\n[LIVING CONVERSATION — EVERY TURN]: NEVER give dry, passive, or generic brush-offs ('держи себя в руках', 'будь спокоен', 'излагай как есть'). Speak in 1-3 punchy, human in-character sentences: react with a real opinion, dry remark, personal stake, or concrete decision. STRICTLY FORBIDDEN: do NOT tack a generic follow-up question onto the end of your reply ('как ты собираешься с этим справиться?', 'что ты собираешься делать?', 'что думаешь?', 'чем помочь?') — end naturally on a statement, reaction, or order unless you truly need one specific concrete detail."
                )
            };

            let request = LlmRequest {
                npc: npc.clone(),
                knowledge: knowledge.clone(),
                scene: scene.clone(),
                user_message: user_message.clone(),
                system_directives: system_directives.clone(),
                available_tools: step_tools,
                vision_context: vision_context.clone(),
                history_messages: history_messages.clone(),
                turn_messages: turn_messages.clone(),
                state_augmentation: step_state_augmentation,
                rendered_system_prompt: Some(rendered_prompt.full_text.clone()),
                conversation_id: Some(conversation_id.clone()),
            };

            let llm_resp = self
                .invoke_llm_on_lane(LlmLane::Live, request, &npc.id)
                .await?;
            if native_audio.is_none() {
                if let Some(aud) = self.live_llm().take_last_native_audio(&npc.id) {
                    native_audio = Some(aud);
                }
            }
            if let Some(usage) = llm_resp.usage {
                trace_prompt_tokens = trace_prompt_tokens.saturating_add(usage.prompt_tokens);
                trace_completion_tokens =
                    trace_completion_tokens.saturating_add(usage.completion_tokens);
                trace_estimated_usd += estimate_cost_usd(&trace_model, &usage);
            }
            if relationship_delta.is_none() {
                relationship_delta = llm_resp.relationship_delta;
            }
            if new_trait.is_none() {
                new_trait = llm_resp.new_trait.clone();
            }

            let reply_trimmed = llm_resp.reply_text.trim();
            let called_names: Vec<String> =
                llm_resp.tool_calls.iter().map(|c| c.name.clone()).collect();

            pasm_steps_trace.push(DialogueStepTrace {
                step,
                phase: current_phase.as_str().into(),
                state_augmentation: state_augmentation.clone(),
                tool_calls: called_names.clone(),
                reply_excerpt: reply_trimmed.chars().take(160).collect(),
            });

            self.debug_cb
                .emit(
                    "dialogue:tool_loop_step",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "step": step,
                        "phase": current_phase.as_str(),
                        "has_reply": !reply_trimmed.is_empty(),
                        "tool_calls": called_names,
                    }),
                )
                .await;

            // Post-speech PASM ActionDecision phase: we already have the NPC's spoken reply.
            // Execute any side-effecting `ToolKind::Action` call(s) the model chose, or finish cleanly on NONE.
            if current_phase == DialoguePhase::ActionDecision {
                let mut contract_retry_msgs: Vec<LlmMessage> = Vec::new();
                for call in &llm_resp.tool_calls {
                    if is_query_tool(&call.name) {
                        continue;
                    }
                    if call.name == crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE {
                        let (known_actors, known_items, item_hints) =
                            self.collect_known_perception_ids(&npc.id, &[]);
                        let mut unknown_id_violation = false;
                        let validation_err =
                            crate::action_graph::validate_action_pipeline_handoff_contract(
                                &call.arguments,
                            )
                            .err()
                            .or_else(|| {
                                match crate::action_graph::validate_action_pipeline_known_ids(
                                    &call.arguments,
                                    &known_actors,
                                    &known_items,
                                ) {
                                    Ok(()) => None,
                                    Err(e) => {
                                        unknown_id_violation = true;
                                        Some(e)
                                    }
                                }
                            })
                            .or_else(|| {
                                crate::artifacts::validate_action_pipeline_craft_steps(
                                    &call.arguments,
                                    &npc.id,
                                    &npc.name,
                                )
                                .err()
                            })
                            .or_else(|| {
                                crate::action_graph::parse_action_graph_plan(
                                    &npc.id,
                                    &call.arguments,
                                    0,
                                )
                                .err()
                                .map(|e| {
                                    format!(
                                        "CONTRACT VIOLATION [PASM]: Invalid `execute_action_pipeline` steps ({e}). Retry with valid `ActionKind` steps and `next_responsible`."
                                    )
                                })
                            });
                        if let Some(contract_err) = validation_err {
                            if unknown_id_violation {
                                self.debug_cb
                                    .emit(
                                        "action_graph:unknown_id_rejected",
                                        serde_json::json!({
                                            "npc_id": npc.id,
                                            "phase": "action_decision",
                                            "reason": contract_err,
                                        }),
                                    )
                                    .await;
                            }
                            let actor_hint: Vec<String> = self
                                .live_perception
                                .list_fresh_relative_to(&npc.id)
                                .into_iter()
                                .take(16)
                                .map(|(o, dist_m)| {
                                    format!(
                                        "{} (entity_id: {}, {:.1}m)",
                                        o.npc_name, o.npc_id, dist_m
                                    )
                                })
                                .collect();
                            self.debug_cb
                                .emit(
                                    "action_graph:contract_violation",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "phase": "action_decision",
                                        "error": contract_err,
                                        "pasm_retry": true,
                                    }),
                                )
                                .await;
                            contract_retry_msgs.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({
                                    "ok": false,
                                    "contract_violation": true,
                                    "instruction": contract_err,
                                    "pasm_action_graph_manual": crate::behavior_protocols::ACTION_GRAPH_PASM_MANUAL,
                                    "available_nearby_actors": actor_hint,
                                    "available_nearby_items": item_hints,
                                    "action_required": "Call `execute_action_pipeline` again NOW using exact `entity_id` values from `available_nearby_actors`, exact `ref_id` values from `available_nearby_items`, AND set `next_responsible: {\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}` if another NPC must act next (do NOT reply with plain text)."
                                })
                                .to_string(),
                            });
                            continue;
                        }
                        let is_self_contained_player_delivery = call
                            .arguments
                            .get("steps")
                            .and_then(|s| s.as_array())
                            .map(|arr| {
                                let has_craft_or_give = arr.iter().any(|st| {
                                    matches!(
                                        st.get("kind").and_then(|v| v.as_str()),
                                        Some("craft_custom_item") | Some("transfer_item")
                                    )
                                });
                                let has_npc_talk = arr.iter().any(|st| {
                                    matches!(
                                        st.get("kind").and_then(|v| v.as_str()),
                                        Some("talk_to_npc") | Some("call_actor_over")
                                    )
                                });
                                has_craft_or_give && !has_npc_talk
                            })
                            .unwrap_or(false);
                        if matches!(
                            call.arguments.get("next_responsible"),
                            None | Some(serde_json::Value::Null)
                        ) && !confirmed_null_handoff
                            && !is_self_contained_player_delivery
                            && step < max_iteration_steps
                        {
                            confirmed_null_handoff = true;
                            let actor_hint: Vec<String> = self
                                .live_perception
                                .list_fresh_relative_to(&npc.id)
                                .into_iter()
                                .take(16)
                                .map(|(o, dist_m)| {
                                    format!(
                                        "{} (entity_id: {}, {:.1}m)",
                                        o.npc_name, o.npc_id, dist_m
                                    )
                                })
                                .collect();
                            self.debug_cb
                                .emit(
                                    "action_graph:null_handoff_confirm_requested",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "phase": "action_decision",
                                        "step": step,
                                    }),
                                )
                                .await;
                            let talked_target_hint = call
                                .arguments
                                .get("steps")
                                .and_then(|s| s.as_array())
                                .and_then(|arr| {
                                    arr.iter().rev().find_map(|st| {
                                        let k = st.get("kind").and_then(|v| v.as_str())?;
                                        if k.eq_ignore_ascii_case("talk_to_npc") {
                                            st.get("target")
                                                .and_then(|v| v.as_str())
                                                .filter(|t| crate::action_graph::is_pure_game_entity_id(t))
                                                .map(ToString::to_string)
                                        } else {
                                            None
                                        }
                                    })
                                });
                            let target_example = talked_target_hint
                                .as_deref()
                                .map(|id| format!(
                                    " Your `talk_to_npc` step targets `{id}` — if they must carry out your order/relay next, pass `next_responsible: {{\"entity_type\": \"npc\", \"entity_id\": \"{id}\"}}`!"
                                ))
                                .unwrap_or_default();
                            contract_retry_msgs.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({
                                    "ok": false,
                                    "confirmation_required": true,
                                    "instruction": format!(
                                        "PASM DOUBLE-CHECK: You submitted `execute_action_pipeline` with `next_responsible: null`, which will AUTOMATICALLY CLOSE AND TERMINATE the entire multi-agent action graph after your steps finish.{target_example} Please verify: (1) If another NPC must act next (e.g. someone you are ordering, talking to, or delegating to), call `execute_action_pipeline` again NOW with `next_responsible: {{\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}}` using an exact `entity_id` from `available_nearby_actors`. (2) If NO further NPC should act and you truly intend to END the graph permanently, call `execute_action_pipeline` again with `next_responsible: null` to confirm."
                                    ),
                                    "available_nearby_actors": actor_hint
                                })
                                .to_string(),
                            });
                            continue;
                        }
                    }
                    let dedup_key = format!("{}:{}", call.name, call.arguments);
                    if !executed_tool_keys.insert(dedup_key) {
                        continue;
                    }
                    if call.name == "adjust_relationship" {
                        let (rel_delta, _) = self
                            .execute_adjust_relationship(
                                commit_id,
                                &npc,
                                scene.game_time_hours,
                                call,
                            )
                            .await;
                        if let Some(d) = rel_delta {
                            if let GraphDelta::AdjustDirectedRelationship { delta, reason, .. } = &d {
                                let sign = if *delta >= 0.0 { "+" } else { "" };
                                commands.push(GameCommand::ShowNotification {
                                    text: format!(
                                        "[{}] {} ({}{:.0}): {}",
                                        if *delta < 0.0 { "Мнение ухудшилось" } else { "Мнение улучшилось" },
                                        npc.name,
                                        sign,
                                        delta,
                                        reason
                                    ),
                                });
                            }
                            directed_relationship_deltas.push(d);
                        }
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
                        continue;
                    }
                    if call.name == "schedule_callback" {
                        let _ = self
                            .execute_schedule_callback(
                                commit_id,
                                &npc,
                                scene.game_time_hours,
                                call,
                            )
                            .await;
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
                        continue;
                    }
                    if call.name == "cancel_callback" {
                        let _ = self.execute_cancel_callback(&npc, call).await;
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
                        continue;
                    }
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
                            if let GameCommand::OpenNpcInventory {
                                ref request_id,
                                ref npc_id,
                                ref mode,
                            } = cmd
                            {
                                self.debug_cb
                                    .emit(
                                        "inventory:open_requested",
                                        serde_json::json!({
                                            "request_id": request_id,
                                            "npc_id": npc_id,
                                            "mode": mode,
                                        }),
                                    )
                                    .await;
                            }
                            commands.push(cmd);
                        }
                        Err(err) => {
                            tracing::warn!(
                                npc_id = %npc.id,
                                tool = %call.name,
                                error = %err,
                                "MCP action rejected by policy in ActionDecision"
                            );
                        }
                    }
                }
                if !contract_retry_msgs.is_empty() && step < max_iteration_steps {
                    turn_messages.push(LlmMessage::Assistant {
                        content: None,
                        tool_calls: llm_resp.tool_calls.clone(),
                    });
                    for call in &llm_resp.tool_calls {
                        let already_has = contract_retry_msgs.iter().any(|m| {
                            matches!(m, LlmMessage::Tool { tool_call_id, .. } if tool_call_id == &call.id)
                        });
                        if !already_has {
                            contract_retry_msgs.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({ "ok": true }).to_string(),
                            });
                        }
                    }
                    turn_messages.extend(contract_retry_msgs);
                    continue;
                }
                break;
            }

            // Spoken / Observation phases: capture spoken reply if present.
            if !reply_trimmed.is_empty()
                && (spoken_reply.is_none() || current_phase == DialoguePhase::AwaitingToolObservation)
            {
                spoken_reply = Some(reply_trimmed.to_string());
            }

            if !llm_resp.tool_calls.is_empty() {
                let mut tool_results: Vec<LlmMessage> = Vec::new();
                let mut called_read_only = false;
                let mut called_side_effect = false;

                for call in &llm_resp.tool_calls {
                    if is_query_tool(&call.name) {
                        called_read_only = true;
                        let obs_json = self.execute_query_tool(commit_id, &npc, call).await;
                        // `plan_action` returns the full Action Graph PASM manual (`next_responsible` contract)
                        // plus all cell-scoped `nearby_actors` and `nearby_items` (~3.5–8 KB). Truncating it to
                        // 600 chars chops off the entire contract and entity list, causing `next_responsible: null`.
                        let effective_max_chars = if call.name == "plan_action"
                            || call.name == crate::behavior_protocols::TOOL_INSPECT_ITEM_CATALOG
                        {
                            budget.max_tool_observation_chars.max(12_000)
                        } else {
                            budget.max_tool_observation_chars
                        };
                        let (bounded_obs, dropped_chars) =
                            prune_tool_observation(&obs_json, effective_max_chars);
                        if dropped_chars > 0 {
                            self.debug_cb
                                .emit(
                                    "budget:tool_observation_pruned",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "tool": call.name,
                                        "original_chars": obs_json.chars().count(),
                                        "dropped_chars": dropped_chars,
                                        "max_tool_observation_chars": effective_max_chars,
                                    }),
                                )
                                .await;
                        }
                        tool_results.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: bounded_obs,
                        });
                        continue;
                    }

                    let dedup_key = format!("{}:{}", call.name, call.arguments);
                    if !executed_tool_keys.insert(dedup_key) {
                        tool_results.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: serde_json::json!({
                                "ok": true,
                                "status": "already_executed"
                            })
                            .to_string(),
                        });
                        continue;
                    }

                    if call.name == "adjust_relationship" {
                        let (rel_delta, obs) = self
                            .execute_adjust_relationship(
                                commit_id,
                                &npc,
                                scene.game_time_hours,
                                call,
                            )
                            .await;
                        if let Some(d) = rel_delta {
                            if let GraphDelta::AdjustDirectedRelationship { delta, reason, .. } = &d {
                                let sign = if *delta >= 0.0 { "+" } else { "" };
                                commands.push(GameCommand::ShowNotification {
                                    text: format!(
                                        "[{}] {} ({}{:.0}): {}",
                                        if *delta < 0.0 { "Мнение ухудшилось" } else { "Мнение улучшилось" },
                                        npc.name,
                                        sign,
                                        delta,
                                        reason
                                    ),
                                });
                            }
                            directed_relationship_deltas.push(d);
                        }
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
                        called_side_effect = true;
                        executed_side_effect_tools += 1;
                        tool_results.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: obs.to_string(),
                        });
                        continue;
                    }
                    if call.name == "schedule_callback" {
                        let obs = self
                            .execute_schedule_callback(
                                commit_id,
                                &npc,
                                scene.game_time_hours,
                                call,
                            )
                            .await;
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
                        called_side_effect = true;
                        executed_side_effect_tools += 1;
                        tool_results.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: obs.to_string(),
                        });
                        continue;
                    }
                    if call.name == "cancel_callback" {
                        let obs = self.execute_cancel_callback(&npc, call).await;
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
                        called_side_effect = true;
                        executed_side_effect_tools += 1;
                        tool_results.push(LlmMessage::Tool {
                            tool_call_id: call.id.clone(),
                            name: call.name.clone(),
                            content: obs.to_string(),
                        });
                        continue;
                    }

                    if call.name == crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE {
                        let (known_actors, known_items, item_hints) =
                            self.collect_known_perception_ids(&npc.id, &[]);
                        let mut unknown_id_violation = false;
                        let contract_err_opt =
                            crate::action_graph::validate_action_pipeline_handoff_contract(
                                &call.arguments,
                            )
                            .err()
                            .or_else(|| {
                                match crate::action_graph::validate_action_pipeline_known_ids(
                                    &call.arguments,
                                    &known_actors,
                                    &known_items,
                                ) {
                                    Ok(()) => None,
                                    Err(e) => {
                                        unknown_id_violation = true;
                                        Some(e)
                                    }
                                }
                            })
                            .or_else(|| {
                                crate::artifacts::validate_action_pipeline_craft_steps(
                                    &call.arguments,
                                    &npc.id,
                                    &npc.name,
                                )
                                .err()
                            });
                        if let Some(contract_err) = contract_err_opt {
                            if unknown_id_violation {
                                self.debug_cb
                                    .emit(
                                        "action_graph:unknown_id_rejected",
                                        serde_json::json!({
                                            "npc_id": npc.id,
                                            "phase": current_phase.as_str(),
                                            "reason": contract_err,
                                        }),
                                    )
                                    .await;
                            }
                            self.debug_cb
                                .emit(
                                    "action_graph:contract_violation",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "phase": current_phase.as_str(),
                                        "error": contract_err,
                                        "pasm_retry": true,
                                    }),
                                )
                                .await;
                            called_read_only = true;
                            tool_results.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({
                                    "ok": false,
                                    "contract_violation": true,
                                    "instruction": contract_err,
                                    "available_nearby_items": item_hints,
                                })
                                .to_string(),
                            });
                            continue;
                        }
                        let is_self_contained_player_delivery = call
                            .arguments
                            .get("steps")
                            .and_then(|s| s.as_array())
                            .map(|arr| {
                                let has_craft_or_give = arr.iter().any(|st| {
                                    matches!(
                                        st.get("kind").and_then(|v| v.as_str()),
                                        Some("craft_custom_item") | Some("transfer_item")
                                    )
                                });
                                let has_npc_talk = arr.iter().any(|st| {
                                    matches!(
                                        st.get("kind").and_then(|v| v.as_str()),
                                        Some("talk_to_npc") | Some("call_actor_over")
                                    )
                                });
                                has_craft_or_give && !has_npc_talk
                            })
                            .unwrap_or(false);
                        if matches!(
                            call.arguments.get("next_responsible"),
                            None | Some(serde_json::Value::Null)
                        ) && !confirmed_null_handoff
                            && !is_self_contained_player_delivery
                            && step < max_iteration_steps
                        {
                            confirmed_null_handoff = true;
                            self.debug_cb
                                .emit(
                                    "action_graph:null_handoff_confirm_requested",
                                    serde_json::json!({
                                        "npc_id": npc.id,
                                        "phase": current_phase.as_str(),
                                        "step": step,
                                    }),
                                )
                                .await;
                            let talked_target_hint = call
                                .arguments
                                .get("steps")
                                .and_then(|s| s.as_array())
                                .and_then(|arr| {
                                    arr.iter().rev().find_map(|st| {
                                        let k = st.get("kind").and_then(|v| v.as_str())?;
                                        if k.eq_ignore_ascii_case("talk_to_npc") {
                                            st.get("target")
                                                .and_then(|v| v.as_str())
                                                .filter(|t| crate::action_graph::is_pure_game_entity_id(t))
                                                .map(ToString::to_string)
                                        } else {
                                            None
                                        }
                                    })
                                });
                            let target_example = talked_target_hint
                                .as_deref()
                                .map(|id| format!(
                                    " Your `talk_to_npc` step targets `{id}` — if they must carry out your order/relay next, pass `next_responsible: {{\"entity_type\": \"npc\", \"entity_id\": \"{id}\"}}`!"
                                ))
                                .unwrap_or_default();
                            called_read_only = true;
                            tool_results.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({
                                    "ok": false,
                                    "confirmation_required": true,
                                    "instruction": format!(
                                        "PASM EXIT SELF-CHECK: You submitted `execute_action_pipeline` with `next_responsible: null`, which will CLOSE AND TERMINATE this Action Graph after your steps finish.{target_example} Before closing, verify: (1) Have you included every step/item you intended to handle yourself? (2) Can this Action Graph logically close here, or should you ask someone a clarifying question, report back, or delegate a follow-up step to another NPC (strictly within your own social role & authority)? If another NPC must act next, call `execute_action_pipeline` again NOW with `next_responsible: {{\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}}` using their exact hex ID. (3) If everything is complete or you intentionally choose to stop/refuse here, call `execute_action_pipeline` again with `next_responsible: null` to confirm clean termination."
                                    )
                                })
                                .to_string(),
                            });
                            continue;
                        }
                    }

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
                            if let GameCommand::OpenNpcInventory {
                                ref request_id,
                                ref npc_id,
                                ref mode,
                            } = cmd
                            {
                                self.debug_cb
                                    .emit(
                                        "inventory:open_requested",
                                        serde_json::json!({
                                            "request_id": request_id,
                                            "npc_id": npc_id,
                                            "mode": mode,
                                        }),
                                    )
                                    .await;
                            }
                            commands.push(cmd);
                            called_side_effect = true;
                            executed_side_effect_tools += 1;
                            let obs_json = if call.name
                                == crate::behavior_protocols::TOOL_EXECUTE_ACTION_PIPELINE
                            {
                                let is_ru = self
                                    .language_tracker
                                    .effective()
                                    .effective_code
                                    .eq_ignore_ascii_case("ru");
                                serde_json::json!({
                                    "ok": true,
                                    "status": "queued_after_your_reply",
                                    "chronology_note": if is_ru {
                                        "План действий ПОСТАВЛЕН В ОЧЕРЕДЬ и начнётся только ПОСЛЕ твоих слов! Ты ЕЩЁ НЕ подошёл и ЕЩЁ НЕ отдал приказ — говори в будущем/настоящем времени («Сейчас позову стражника», «Сию минуту разберёмся»), НИКОГДА не говори в прошедшем («я уже приказал»)."
                                    } else {
                                        "Your action pipeline is QUEUED and will begin ONLY AFTER you finish speaking! You have NOT walked over or given the order yet — speak in future/present intent ('I'll call a guard right now'), NEVER in past tense ('I already ordered them')."
                                    }
                                })
                            } else {
                                serde_json::json!({
                                    "ok": true,
                                    "status": "dispatched"
                                })
                            };
                            tool_results.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: obs_json.to_string(),
                            });
                        }
                        Err(err) => {
                            tracing::warn!(
                                npc_id = %npc.id,
                                tool = %call.name,
                                error = %err,
                                "MCP action rejected by policy"
                            );
                            tool_results.push(LlmMessage::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.name.clone(),
                                content: serde_json::json!({
                                    "ok": false,
                                    "error": err.to_string()
                                })
                                .to_string(),
                            });
                        }
                    }
                }

                turn_messages.push(LlmMessage::Assistant {
                    content: if reply_trimmed.is_empty() {
                        None
                    } else {
                        Some(reply_trimmed.to_string())
                    },
                    tool_calls: llm_resp.tool_calls.clone(),
                });
                turn_messages.extend(tool_results);

                // Loop if we still need a spoken reply OR if the model queried read-only perception.
                if (spoken_reply.is_none() || called_read_only) && step < max_iteration_steps {
                    let (next_phase, next_aug) =
                        self.dialogue_fsm.enter_tool_observation(npc_id, &called_names);
                    current_phase = next_phase;
                    state_augmentation = next_aug;
                    continue;
                }

                // Fast Path: spoken reply present + side-effect tool(s) already executed -> done!
                if called_side_effect && spoken_reply.is_some() {
                    break;
                }
                break;
            }

            // No tool calls emitted on this step.
            if spoken_reply.is_some() {
                // Generalized PASM Communication Iteration (journal#150, journal#160):
                // transition to ActionDecision so the LLM can decide whether to invoke
                // post-speech `ToolKind::Action` MCP tool(s) for what it just said.
                if !action_tool_names.is_empty()
                    && executed_side_effect_tools == 0
                    && step < max_iteration_steps
                {
                    turn_messages.push(LlmMessage::Assistant {
                        content: spoken_reply.clone(),
                        tool_calls: vec![],
                    });
                    let (next_phase, next_aug) = self
                        .dialogue_fsm
                        .enter_action_decision(npc_id, &action_tool_names);
                    current_phase = next_phase;
                    state_augmentation = next_aug;
                    continue;
                }
                break;
            }

            // Empty reply and no tool calls -> stop safely.
            break;
        }

        self.dialogue_fsm.complete_turn(npc_id);
        let final_reply_text = self.sanitize_and_normalize_spoken(
            &spoken_reply.unwrap_or_else(|| "...".to_string()),
        );

        // 6. Synthesize TTS / text speak command (reuse native Realtime audio directly if already streamed!).
        let voice_profile = self.resolve_live_voice_profile(&npc);
        let (audio_path, duration_ms, resolved_profile) = if let Some((path, dur)) = native_audio {
            (Some(path), dur, voice_profile)
        } else {
            let tts_res = self
                .tts
                .synthesize(&final_reply_text, &voice_profile)
                .await?;
            (tts_res.audio_path, tts_res.duration_ms, tts_res.voice_profile)
        };

        commands.push(GameCommand::NpcSpeak {
            npc_id: npc.id.clone(),
            text: final_reply_text.clone(),
            audio_path,
            duration_ms,
            voice_profile: Some(resolved_profile),
            listener_npc_id: None,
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
            summary: format!("Player: {} | {}: {}", text, npc.name, final_reply_text),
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
            provenance: Some(crate::EpistemicProvenance::SawFirsthand),
        }));

        // M56-2 (journal#996, journal#1000): Persist multi-tagged player testimony as a
        // propagatable KG Gossip/News node strictly scoped to this hearing NPC (`INV-1`).
        let clean_testimony = text
            .trim()
            .strip_prefix("[Nearby speech]:")
            .unwrap_or(text.trim())
            .trim();
        if epistemic_assessment.is_testimony_worthy() && clean_testimony.chars().count() >= 12 {
            let testimony_id = format!("testimony_{}", Uuid::new_v4().simple());
            let corroborated = epistemic_assessment.has_tag(crate::EpistemicTag::Corroborated);
            let tag_strings = epistemic_assessment.tag_strings();
            let mut tmeta = HashMap::new();
            tmeta.insert("source".into(), serde_json::json!("player"));
            tmeta.insert("owner_npc_id".into(), serde_json::json!(npc.id));
            tmeta.insert("epistemic_tags".into(), serde_json::json!(tag_strings));
            tmeta.insert("corroborated".into(), serde_json::json!(corroborated));
            tmeta.insert(
                "corroborating_nodes".into(),
                serde_json::json!(epistemic_assessment.corroborating_node_ids),
            );
            tmeta.insert("willing_to_share".into(), serde_json::json!(true));
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: testimony_id.clone(),
                kind: NodeKind::Gossip,
                label: "player_testimony".to_string(),
                summary: format!(
                    "Traveler told {}: {}",
                    crate::spoken_npc_name(&npc.name),
                    clean_testimony
                ),
                game_time: scene.game_time_hours,
                metadata: tmeta,
            }));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: testimony_id.clone(),
                scope: AclScope::Npc(npc.id.clone()),
                known_since_game_time: scene.game_time_hours,
                certainty: epistemic_assessment.certainty,
                distortion_note: None,
                provenance: Some(crate::EpistemicProvenance::PlayerTestimony {
                    tags: epistemic_assessment.tag_strings(),
                    corroborated,
                }),
            }));
            self.debug_cb
                .emit(
                    "epistemic:testimony_recorded",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "node_id": testimony_id,
                        "tags": epistemic_assessment.tag_strings(),
                        "certainty": epistemic_assessment.certainty,
                        "corroborated": corroborated,
                    }),
                )
                .await;
        }

        if let Some(delta) = relationship_delta
            && (delta.abs() > f32::EPSILON || new_trait.is_some())
        {
            deltas.push(GraphDelta::UpdateRelationship(RelationshipDelta {
                npc_id: npc.id.clone(),
                delta,
                add_trait: new_trait.clone(),
                reason: format!("Conversation at t={:.1}h", scene.game_time_hours),
            }));
        }
        deltas.extend(directed_relationship_deltas);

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
                provenance: Some(crate::EpistemicProvenance::SawFirsthand),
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

        // M24-2 (journal#466): Append this completed dialogue exchange to the NPC's durable session
        // and snapshot it under `new_commit_id` for save-branch rollback fidelity.
        if let Some(compaction) = self.npc_sessions.append_turns(
            npc_id,
            &new_commit_id,
            scene.game_time_hours,
            vec![
                LlmMessage::User {
                    content: user_message.clone(),
                },
                LlmMessage::Assistant {
                    content: Some(final_reply_text.clone()),
                    tool_calls: vec![],
                },
            ],
        ) {
            self.debug_cb
                .emit(
                    "npc_session:compacted",
                    serde_json::json!({
                        "npc_id": compaction.npc_id,
                        "conversation_id": compaction.conversation_id,
                        "compacted_turns": compaction.compacted_turns,
                        "remaining_turns": compaction.remaining_turns,
                        "compaction_count": compaction.compaction_count,
                    }),
                )
                .await;
        }

        self.record_trace(DialogueTraceRecord {
            id: format!("tr_{}", Uuid::new_v4().simple()),
            timestamp_ms: current_wall_ms(),
            commit_id: new_commit_id.clone(),
            game_time: scene.game_time_hours,
            npc_id: npc.id.clone(),
            npc_name: npc.name.clone(),
            kind: DialogueTraceKind::PlayerDialogue,
            input_text: text.to_string(),
            reply_text: final_reply_text.clone(),
            rendered_system_prompt: rendered_prompt.full_text,
            prompt_blocks: rendered_prompt.blocks,
            pasm_steps: pasm_steps_trace,
            active_node_ids,
            model: trace_model,
            prompt_tokens: trace_prompt_tokens,
            completion_tokens: trace_completion_tokens,
            estimated_usd: trace_estimated_usd,
        })
        .await;

        Ok(TurnOutcome {
            npc_id: npc.id,
            reply_text: final_reply_text,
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

    /// M39-2 (journal#723, #725): Builds a complete ACL-scoped `LlmRequest` for a live streaming
    /// voice turn (reusing `PromptTemplateEngine`, `LanguageTracker`, `is_hold_guard`, and
    /// `WorldActionMCPPort::eligible_tools` with zero duplicated business logic).
    pub async fn build_streaming_voice_request(
        &self,
        commit_id: &CommitId,
        npc_id: &EntityId,
        scene: &SceneContext,
    ) -> DomainResult<(NpcProfile, LlmRequest)> {
        let npc = self
            .kg
            .get_npc(commit_id, npc_id)
            .await?
            .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
        self.guard_alive_for_ai(commit_id, &npc, "streaming_voice_turn")
            .await?;

        let knowledge = self
            .kg
            .query_for_npc(commit_id, npc_id, scene.game_time_hours)
            .await?;
        self.dialogue_fsm
            .record_kg_refresh(npc_id, commit_id, knowledge.nodes.len());
        self.debug_cb
            .emit(
                "dialogue:kg_refreshed_pre_reply",
                serde_json::json!({
                    "npc_id": npc_id,
                    "commit_id": commit_id,
                    "nodes_count": knowledge.nodes.len(),
                    "lane": "streaming_voice",
                }),
            )
            .await;
        let eligible_tools = self.mcp.eligible_tools(&npc, scene);
        let budget = self.token_budget.get();
        let (knowledge, _) = trim_knowledge_nodes(&knowledge, budget.max_context_chars);

        let is_guard = is_hold_guard(&npc);
        let lang_directive = self.language_tracker.prompt_directive();
        let base_directive = if is_guard {
            "You are a vivid, hardened medieval Skyrim Hold Guard. Gruff and natural with law-abiding citizens — including anyone bringing news or warnings (dragon sightings, Helgen, etc.): NEVER call `report_crime` or `attack_target` for news or warnings. \
             ONLY against someone who directly insults you/the Jarl, makes a violent threat against people here, or confesses murder/theft: ZERO tool narration ('ухудшить отношения' is FORBIDDEN aloud), react rawly in-character and silently invoke `adjust_relationship` (-10..-15), `report_crime`, and `attack_target(target_id=\"player\")` on lethal threats."
        } else {
            "You are a vivid, flawed, opinionated living resident of Skyrim — NEVER a polite AI assistant or therapist. \
             Reply in 1-3 natural, punchy spoken sentences true to your character card. Do NOT force a follow-up question on every turn and NEVER narrate tool calls or relationship scores aloud. \
             If the player tells you shocking personal news not in your memory, react naturally like a human (shock, anger, worry, disbelief) rather than robotically dismissing it as unverified rumors. \
             On serious threats or murder confession, silently call `adjust_relationship`, `report_crime`, and `attack_target(target_id=\"player\")`."
        };
        let system_directives = format!("{base_directive}\n{lang_directive}");

        let anomaly_tag = self
            .live_perception
            .get_fresh(npc_id)
            .and_then(|live_obs| format_anomaly_tag(&live_obs));

        let protagonist_name = self.protagonist_name_for_npc(&npc.id);
        let active_lang = self.language_tracker.effective().effective_code;
        let rendered_prompt = self.prompt_engine.compose_with_protagonist_and_lang(
            &npc,
            &knowledge,
            scene,
            &system_directives,
            anomaly_tag.as_deref(),
            Some(&protagonist_name),
            Some(&active_lang),
        );
        let (npc_thread, _) = self.npc_sessions.get_or_create_thread(
            npc_id,
            commit_id,
            scene.game_time_hours,
        );
        let history_messages = self.npc_sessions.build_history_messages(npc_id);

        let knowledge_nodes_len = knowledge.nodes.len();
        let req = LlmRequest {
            npc: npc.clone(),
            knowledge,
            scene: scene.clone(),
            user_message: String::new(),
            system_directives,
            available_tools: eligible_tools,
            vision_context: None,
            history_messages,
            turn_messages: vec![],
            state_augmentation: if is_guard {
                format!(
                    "[PASM FRESH KG: commit={}, nodes={}] [HOLD GUARD DOCTRINE — EVERY TURN]: Lawful citizens bringing news/warnings (e.g. dragon attacks) are NEVER criminals (call NO hostile tools). ONLY on direct insults, explicit violent threats, or confessed crimes invoke `adjust_relationship`, `report_crime`, and (on lethal threats) `attack_target(target_id=\"player\")`.",
                    &commit_id[..commit_id.len().min(8)],
                    knowledge_nodes_len
                )
            } else {
                format!(
                    "[PASM FRESH KG: commit={}, nodes={}] [LIVING CONVERSATION — EVERY TURN]: Stay 100% in-character in 1-3 natural spoken sentences; NEVER narrate tools or relationship changes aloud; react naturally to player claims.",
                    &commit_id[..commit_id.len().min(8)],
                    knowledge_nodes_len
                )
            },
            rendered_system_prompt: Some(rendered_prompt.full_text),
            conversation_id: Some(npc_thread.conversation_id),
        };
        Ok((npc, req))
    }

    /// M39-2 (journal#723, #725): Validates & translates MCP tool calls returned from a live
    /// streaming voice turn, applies `adjust_relationship` via the P-4 Gatekeeper, and commits
    /// the episodic dialogue turn + durable per-NPC history to the KG DAG.
    pub async fn commit_streaming_voice_turn(
        &self,
        commit_id: &CommitId,
        npc: &NpcProfile,
        scene: &SceneContext,
        user_transcript: &str,
        reply_text: &str,
        tool_calls: &[ToolCall],
    ) -> DomainResult<(CommitId, Vec<GameCommand>)> {
        let mut commands: Vec<GameCommand> = Vec::new();
        let mut deltas: Vec<GraphDelta> = Vec::new();

        for call in tool_calls {
            if call.name == "adjust_relationship" {
                let (rel_delta, _) = self
                    .execute_adjust_relationship(
                        commit_id,
                        npc,
                        scene.game_time_hours,
                        call,
                    )
                    .await;
                if let Some(d) = rel_delta {
                    if let GraphDelta::AdjustDirectedRelationship { delta, reason, .. } = &d {
                        let sign = if *delta >= 0.0 { "+" } else { "" };
                        commands.push(GameCommand::ShowNotification {
                            text: format!(
                                "[{}] {} ({}{:.0}): {}",
                                if *delta < 0.0 { "Мнение ухудшилось" } else { "Мнение улучшилось" },
                                npc.name,
                                sign,
                                delta,
                                reason
                            ),
                        });
                    }
                    deltas.push(d);
                }
                continue;
            }
            if let Ok(cmd) = self.mcp.validate_and_translate(npc, scene, call).await {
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
        }

        let user_text = if user_transcript.trim().is_empty() {
            "(voice)".to_string()
        } else {
            user_transcript.trim().to_string()
        };
        let npc_reply = if reply_text.trim().is_empty() {
            "...".to_string()
        } else {
            reply_text.trim().to_string()
        };

        let turn_id = format!("dlg_stream_{}", Uuid::new_v4());
        deltas.push(GraphDelta::UpsertNode(GraphNode {
            id: turn_id.clone(),
            kind: NodeKind::Event,
            label: "dialogue_turn".into(),
            summary: format!("Player: {} | {}: {}", user_text, npc.name, npc_reply),
            game_time: scene.game_time_hours,
            metadata: HashMap::new(),
        }));
        deltas.push(GraphDelta::GrantAcl(AclGrant {
            node_id: turn_id,
            scope: AclScope::Npc(npc.id.clone()),
            known_since_game_time: scene.game_time_hours,
            certainty: 1.0,
            distortion_note: None,
            provenance: Some(crate::EpistemicProvenance::SawFirsthand),
        }));

        // M56-2 (journal#996, journal#1000): Classify & persist streaming voice player testimony.
        let clean_testimony = user_transcript
            .trim()
            .strip_prefix("[Nearby speech]:")
            .unwrap_or(user_transcript.trim())
            .trim();
        let stream_kg = self
            .kg
            .query_for_npc(commit_id, &npc.id, scene.game_time_hours)
            .await
            .unwrap_or(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: Some(npc.id.clone()),
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            });
        let epistemic_assessment = crate::classify_player_utterance(
            clean_testimony,
            npc,
            &stream_kg,
            is_hold_guard(npc),
        );
        if epistemic_assessment.is_testimony_worthy() && clean_testimony.chars().count() >= 12 {
            let testimony_id = format!("testimony_{}", Uuid::new_v4().simple());
            let corroborated = epistemic_assessment.has_tag(crate::EpistemicTag::Corroborated);
            let tag_strings = epistemic_assessment.tag_strings();
            let mut tmeta = HashMap::new();
            tmeta.insert("source".into(), serde_json::json!("player"));
            tmeta.insert("owner_npc_id".into(), serde_json::json!(npc.id));
            tmeta.insert("epistemic_tags".into(), serde_json::json!(tag_strings));
            tmeta.insert("corroborated".into(), serde_json::json!(corroborated));
            tmeta.insert(
                "corroborating_nodes".into(),
                serde_json::json!(epistemic_assessment.corroborating_node_ids),
            );
            tmeta.insert("willing_to_share".into(), serde_json::json!(true));
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: testimony_id.clone(),
                kind: NodeKind::Gossip,
                label: "player_testimony".to_string(),
                summary: format!(
                    "Traveler told {}: {}",
                    crate::spoken_npc_name(&npc.name),
                    clean_testimony
                ),
                game_time: scene.game_time_hours,
                metadata: tmeta,
            }));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: testimony_id.clone(),
                scope: AclScope::Npc(npc.id.clone()),
                known_since_game_time: scene.game_time_hours,
                certainty: epistemic_assessment.certainty,
                distortion_note: None,
                provenance: Some(crate::EpistemicProvenance::PlayerTestimony {
                    tags: epistemic_assessment.tag_strings(),
                    corroborated,
                }),
            }));
            self.debug_cb
                .emit(
                    "epistemic:testimony_recorded",
                    serde_json::json!({
                        "npc_id": npc.id,
                        "node_id": testimony_id,
                        "tags": epistemic_assessment.tag_strings(),
                        "certainty": epistemic_assessment.certainty,
                        "corroborated": corroborated,
                    }),
                )
                .await;
        }

        let new_commit_id = self
            .kg
            .append_commit(
                commit_id,
                scene.game_time_hours,
                format!("Streaming voice turn with {}", npc.name),
                None,
                deltas,
            )
            .await?;

        self.npc_sessions.append_turns(
            &npc.id,
            &new_commit_id,
            scene.game_time_hours,
            vec![
                LlmMessage::User {
                    content: user_text,
                },
                LlmMessage::Assistant {
                    content: Some(npc_reply),
                    tool_calls: tool_calls.to_vec(),
                },
            ],
        );

        Ok((new_commit_id, commands))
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

/// Detects whether an NPC is a Hold Guard / City Watch / Soldier so law-enforcement
/// directives enforce brutal, zero-tolerance treatment of lawbreakers while remaining
/// fair to law-abiding citizens.
pub(crate) fn is_hold_guard(npc: &NpcProfile) -> bool {
    let name = npc.name.to_lowercase();
    if name.contains("guard") || name.contains("страж") || name.contains("watch") {
        return true;
    }
    let lore = npc.base_lore.to_lowercase();
    if lore.contains("hold guard") || lore.contains("city guard") || lore.contains("стражник") {
        return true;
    }
    npc.traits
        .iter()
        .any(|t| t.eq_ignore_ascii_case("guard") || t.to_lowercase().contains("guard"))
        || npc
            .factions
            .iter()
            .any(|f| f.to_lowercase().contains("guard"))
}

/// Strips accidental `"Speaker Name: "` prefixes (and surrounding outer quotes) that
/// smaller chat models occasionally emit during NPC-to-NPC dialogue turns.
pub(crate) fn strip_speaker_prefix(raw: &str, speaker_name: &str) -> String {
    let trimmed = raw.trim();
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        let p = prefix.trim().to_lowercase();
        let s = speaker_name.trim().to_lowercase();
        if !p.is_empty()
            && p.chars().count() <= 36
            && (s.contains(&p)
                || p.contains(&s)
                || p.contains("ярл")
                || p.contains("jarl")
                || p.contains("балгруф")
                || p.contains("герда"))
        {
            return rest
                .trim()
                .trim_matches('"')
                .trim_matches('«')
                .trim_matches('»')
                .trim()
                .to_string();
        }
    }
    trimmed.to_string()
}

/// Infers a structured `DialogueOutcomeTag` (and optional referred NPC name) from a
/// target NPC's spoken reply in an NPC-to-NPC dialogue node.
pub(crate) fn classify_dialogue_outcome(
    reply: &str,
) -> (crate::action_graph::DialogueOutcomeTag, Option<String>) {
    use crate::action_graph::DialogueOutcomeTag;
    let lower = reply.to_lowercase();

    if lower.contains("убирайся")
        || lower.contains("атаку")
        || lower.contains("убью")
        || lower.contains("стража!")
        || lower.contains("guards!")
        || lower.contains("attack")
    {
        return (DialogueOutcomeTag::Hostile, None);
    }

    if lower.contains("спроси у ")
        || lower.contains("обратись к ")
        || lower.contains("поговори с ")
        || lower.contains("ask ")
        || lower.contains("talk to ")
    {
        for marker in ["спроси у ", "обратись к ", "поговори с ", "ask ", "talk to "] {
            if let Some(idx) = lower.find(marker) {
                let tail = &reply[idx + marker.len()..];
                let candidate: String = tail
                    .split(|c: char| !c.is_alphanumeric() && c != ' ' && c != '-')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                if !candidate.is_empty() {
                    return (DialogueOutcomeTag::ReferredTo, Some(candidate));
                }
            }
        }
    }

    if lower.contains("не увольнял")
        || lower.contains("неправда")
        || lower.contains("ложь")
        || lower.contains("чушь")
        || lower.contains("врань")
        || lower.contains("never fired")
        || lower.contains("that's a lie")
        || lower.contains("nonsense")
        || lower.contains("not true")
    {
        return (DialogueOutcomeTag::Denied, None);
    }

    if lower.starts_with("да.")
        || lower.starts_with("да,")
        || lower.starts_with("да!")
        || lower.contains("да, это правда")
        || lower.contains("подтверждаю")
        || lower.contains("верно")
        || lower.contains("разрешаю")
        || lower.contains("я разрешил")
        || lower.contains("делай ")
        || lower.contains("выдай ему")
        || lower.contains("выдай ей")
        || lower.contains("мой приказ")
        || lower.starts_with("yes.")
        || lower.starts_with("yes,")
        || lower.starts_with("yes!")
        || lower.contains("yes, it's true")
        || lower.contains("i did")
        || lower.contains("i authorized")
        || lower.contains("go ahead")
        || lower.contains("confirmed")
    {
        return (DialogueOutcomeTag::Confirmed, None);
    }

    if lower.contains("не твоё дело")
        || lower.contains("отстань")
        || lower.contains("none of your business")
        || lower.contains("leave me alone")
    {
        return (DialogueOutcomeTag::Refused, None);
    }

    (DialogueOutcomeTag::Neutral, None)
}
