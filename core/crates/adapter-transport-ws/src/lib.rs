pub mod director_adapters;
pub mod harness_llm_bridge;
pub mod scenario_router;

pub use harness_llm_bridge::{
    classify_openai_request, harness_llm_router, maybe_harness_llm_router, HarnessLlmBridge,
    HarnessLlmBridgeConfig,
};

use async_trait::async_trait;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use domain::{
    AclGrant, AclScope, ActiveTemplateQuest, AgentOrchestrator, AuditStreamKind, CommitId,
    DebugCallbackPort, DomainError, DomainResult, Envelope, GameCommand, GameEvent, GraphDelta,
    GraphNode, KnowledgeGraphPort, MemoryConsolidationEngine, MemoryExtractionInput,
    NewAuditRecord, NodeKind, NoopSessionAuditPort, NpcProfile, PerceptionChannel,
    PropagationRadius, QuestTemplateEngine, QuestTemplateRequest, QuestTransition,
    ReputationEscalationEngine, SensoryTriggerEngine, SessionAuditPort, WorldEvent, WorldPack,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionJournalEntry {
    pub id: String,
    pub timestamp: String,
    pub commit_id: Option<CommitId>,
    pub kind: String,
    pub summary: String,
    pub payload: serde_json::Value,
}

/// Env-gated HTTP callback emitter (`MULTITOOL_DEBUG_MODE=1` + `MULTITOOL_CALLBACK_URL`).
/// Writes EVERY callback as JSONL to `data/logs/debug_callbacks.jsonl` (or `MULTITOOL_CALLBACK_LOG_FILE`),
/// while only HTTP-POSTing high-signal lifecycle/action callbacks to `MULTITOOL_CALLBACK_URL` so the
/// agent feed is not flooded by high-frequency `ws:game_event_received`, `perception:*`, `world_sim:*`,
/// `kg:*`, or `overlay:*` ticks. Set `MULTITOOL_CALLBACK_VERBOSE=1` to HTTP-POST every callback.
pub struct EnvHttpDebugCallback {
    client: reqwest::Client,
    url: Option<String>,
    enabled: bool,
    verbose: bool,
    log_path: std::path::PathBuf,
    log_lock: Mutex<()>,
}

impl EnvHttpDebugCallback {
    pub fn from_env() -> Self {
        let enabled = std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() == Some("1");
        let verbose = std::env::var("MULTITOOL_CALLBACK_VERBOSE").ok().as_deref() == Some("1");
        let url = std::env::var("MULTITOOL_CALLBACK_URL").ok();
        let log_path = std::env::var("MULTITOOL_CALLBACK_LOG_FILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("data/logs/debug_callbacks.jsonl"));
        Self {
            client: reqwest::Client::new(),
            url,
            enabled,
            verbose,
            log_path,
            log_lock: Mutex::new(()),
        }
    }

    pub fn with_url(url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: Some(url.into()),
            enabled: true,
            verbose: true,
            log_path: std::path::PathBuf::from("data/logs/debug_callbacks.jsonl"),
            log_lock: Mutex::new(()),
        }
    }

    fn should_forward(&self, label: &str) -> bool {
        if self.verbose {
            return true;
        }
        label.starts_with("action_graph:")
            || label.starts_with("dialogue:")
            || label.starts_with("error:")
            || label.starts_with("budget:")
            || matches!(
                label,
                "mcp:action_dispatched"
                    | "game:command_ack"
                    | "audio:spatial_command_dispatched"
                    | "llm:dual_role_configured"
                    | "perception:caller_relative_distances_computed"
                    | "callback-check"
            )
    }

    fn append_to_log_file(&self, label: &str, forwarded: bool, payload: &serde_json::Value) {
        use std::io::Write;
        let _guard = self.log_lock.lock().ok();
        if let Some(parent) = self.log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)
        {
            let line = serde_json::json!({
                "ts": chrono::Utc::now().to_rfc3339(),
                "label": label,
                "forwarded": forwarded,
                "payload": payload,
            });
            let _ = writeln!(file, "{line}");
        }
    }
}

#[async_trait]
impl DebugCallbackPort for EnvHttpDebugCallback {
    async fn emit(&self, label: &str, payload: serde_json::Value) {
        if !self.enabled {
            return;
        }
        let forwarded = self.should_forward(label);
        self.append_to_log_file(label, forwarded, &payload);
        if !forwarded {
            return;
        }
        let Some(url) = &self.url else {
            return;
        };
        let body = serde_json::json!({
            "uuid": Uuid::new_v4().to_string(),
            "type": "notification",
            "label": label,
            "text": payload.to_string(),
        });
        let _ = self.client.post(url).json(&body).send().await;
    }
}

/// Recorded acknowledgement from the game adapter for a pushed `GameCommand` (DEV-1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandAckRecord {
    pub timestamp: String,
    pub request_id: String,
    pub command: String,
    pub success: bool,
    pub detail: String,
    pub data: serde_json::Value,
}

/// M60-3 (journal#1068, #1072): Broadcast record for native SKSE `GameEvent::WatchedActorCallback`
/// so active `ActionGraphRunner` waits & approaches react immediately without polling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchedActorCallbackRecord {
    pub plan_id: String,
    pub actor_id: String,
    pub event_kind: domain::WatchedActorEventKind,
    pub detail: String,
    pub distance_m: Option<f32>,
    pub data: serde_json::Value,
    pub game_time_hours: f64,
}

/// Live status of the Zero-LLM Offline World Simulation loop (M9-2, journal#213).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldLoopStatus {
    pub running: bool,
    pub steps_completed: u64,
    pub seed: u64,
    pub game_time_hours: f64,
    pub interval_ms: u64,
    pub hours_step: f64,
    pub events_per_step: usize,
    pub player_location: String,
    pub total_events_generated: u64,
    pub llm_calls: u64,
}

/// Result of a single Zero-LLM Offline World Simulation step (M9-2, journal#213).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldLoopStepOutcome {
    pub commit_id: CommitId,
    pub game_time_hours: f64,
    pub steps_completed: u64,
    pub events_generated: Vec<String>,
    pub new_rumor_grants: usize,
    pub gossip_grants: usize,
    pub escalations_triggered: usize,
    pub llm_calls: u64,
}

struct OfflineWorldLoopMeta {
    interval_ms: u64,
    hours_step: f64,
    events_per_step: usize,
    player_location: String,
}

impl Default for OfflineWorldLoopMeta {
    fn default() -> Self {
        Self {
            interval_ms: 2500,
            hours_step: 4.0,
            events_per_step: 1,
            player_location: "whiterun".into(),
        }
    }
}

/// Configuration for the Save-Load-Gated, Proximity-Scoped AI Life Loop (M11-2, journal#238).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiLifeLoopConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Maximum number of nearest living NPCs included in autonomous LLM cognition (economy circle).
    #[serde(default = "default_economy_max_npcs")]
    pub economy_circle_max_npcs: usize,
    /// Maximum distance from the player (meters) for an NPC to enter the economy circle.
    #[serde(default = "default_economy_radius_m")]
    pub economy_circle_radius_m: f32,
    /// Background tick interval in seconds once armed.
    #[serde(default = "default_life_tick_secs")]
    pub tick_interval_secs: u64,
    /// Minimum seconds between autonomous radiant NPC-to-NPC banter exchanges.
    #[serde(default = "default_banter_cooldown_secs")]
    pub banter_cooldown_secs: u64,
    /// Minimum seconds between autonomous per-NPC worldview synthesis / ambient self-talk.
    #[serde(default = "default_worldview_cooldown_secs")]
    pub worldview_cooldown_secs: u64,
    /// Hard cap on autonomous LLM calls per rolling 60-second window.
    #[serde(default = "default_max_llm_per_min")]
    pub max_llm_calls_per_minute: u32,
}

fn default_true() -> bool {
    true
}
fn default_economy_max_npcs() -> usize {
    5
}
fn default_economy_radius_m() -> f32 {
    25.0
}
fn default_life_tick_secs() -> u64 {
    10
}
fn default_banter_cooldown_secs() -> u64 {
    20
}
fn default_worldview_cooldown_secs() -> u64 {
    30
}
fn default_max_llm_per_min() -> u32 {
    12
}

impl Default for AiLifeLoopConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            economy_circle_max_npcs: default_economy_max_npcs(),
            economy_circle_radius_m: default_economy_radius_m(),
            tick_interval_secs: default_life_tick_secs(),
            banter_cooldown_secs: default_banter_cooldown_secs(),
            worldview_cooldown_secs: default_worldview_cooldown_secs(),
            max_llm_calls_per_minute: default_max_llm_per_min(),
        }
    }
}

/// Snapshot of one NPC currently inside the player's proximity economy circle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EconomyCircleNpc {
    pub npc_id: String,
    pub npc_name: String,
    pub location_id: String,
    pub distance_meters: f32,
}

/// Live status of the Save-Load-Gated AI Life Loop (exposed via `GET /api/life-loop/status`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiLifeLoopStatus {
    pub armed: bool,
    pub active_save_name: Option<String>,
    pub config: AiLifeLoopConfig,
    pub ticks_completed: u64,
    pub economy_circle_npcs: Vec<EconomyCircleNpc>,
    pub last_banter_pair: Option<(String, String)>,
    pub last_worldview_npc: Option<String>,
    pub llm_calls_in_window: u32,
}

/// Outcome of a single AI Life Loop tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiLifeTickOutcome {
    pub ran: bool,
    pub reason: String,
    pub economy_circle_npcs: Vec<EconomyCircleNpc>,
    pub worldview_npc: Option<String>,
    pub worldview_opinions_count: usize,
    pub banter_pair: Option<(String, String)>,
    pub banter_lines_count: usize,
    pub commands_pushed: usize,
    pub offline_events_generated: Vec<String>,
    pub new_rumor_grants: usize,
}

struct AiLifeLoopState {
    armed: bool,
    active_save_name: Option<String>,
    config: AiLifeLoopConfig,
    ticks_completed: u64,
    last_banter_ms: u64,
    last_worldview_ms: u64,
    last_banter_pair: Option<(String, String)>,
    last_worldview_npc: Option<String>,
    llm_window_start_ms: u64,
    llm_calls_in_window: u32,
}

impl Default for AiLifeLoopState {
    fn default() -> Self {
        Self {
            armed: false,
            active_save_name: None,
            config: AiLifeLoopConfig::default(),
            ticks_completed: 0,
            last_banter_ms: 0,
            last_worldview_ms: 0,
            last_banter_pair: None,
            last_worldview_npc: None,
            llm_window_start_ms: 0,
            llm_calls_in_window: 0,
        }
    }
}

/// Shared runtime state connecting WebSocket IPC, Dashboard API, and Domain Core.
/// Configurable cadence presets for WorldSim ticker, ConsequenceDirector, and Courier delivery (M24-3, #459).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimCadencePreset {
    Extreme,
    Normal,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimCadenceConfig {
    pub preset: SimCadencePreset,
    pub world_tick_interval_secs: u64,
    pub courier_cooldown_secs: u64,
    pub director_cooldown_secs: u64,
    /// M26-3 (#528, #503): 5x-10x longer cooldown before the SAME arc can advance again.
    #[serde(default = "default_per_arc_cooldown")]
    pub per_arc_cooldown_secs: u64,
    /// M26-3 (#528, #506): Max distinct-arc letters batched per courier visit (default 3).
    #[serde(default = "default_courier_batch_size")]
    pub courier_batch_size: usize,
    /// M26-3 (#528, #506): Target interval between batched courier visits (default 60s).
    #[serde(default = "default_courier_batch_interval")]
    pub courier_batch_interval_secs: u64,
}

fn default_per_arc_cooldown() -> u64 {
    180
}
fn default_courier_batch_size() -> usize {
    3
}
fn default_courier_batch_interval() -> u64 {
    60
}

impl SimCadenceConfig {
    pub fn extreme() -> Self {
        Self {
            preset: SimCadencePreset::Extreme,
            world_tick_interval_secs: 5,
            courier_cooldown_secs: 40,
            director_cooldown_secs: 40,
            per_arc_cooldown_secs: 180,
            courier_batch_size: 3,
            courier_batch_interval_secs: 60,
        }
    }

    pub fn normal() -> Self {
        Self {
            preset: SimCadencePreset::Normal,
            world_tick_interval_secs: 15,
            courier_cooldown_secs: 300,
            director_cooldown_secs: 120,
            per_arc_cooldown_secs: 900,
            courier_batch_size: 2,
            courier_batch_interval_secs: 300,
        }
    }
}

impl Default for SimCadenceConfig {
    fn default() -> Self {
        // Default 0s courier cooldown in unit tests; live sidecar calls `apply_sim_cadence_preset(Extreme)`.
        Self {
            preset: SimCadencePreset::Extreme,
            world_tick_interval_secs: 5,
            courier_cooldown_secs: 0,
            director_cooldown_secs: 45,
            per_arc_cooldown_secs: 180,
            courier_batch_size: 3,
            courier_batch_interval_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimCadenceUpdateRequest {
    #[serde(default)]
    pub preset: Option<SimCadencePreset>,
    #[serde(default)]
    pub world_tick_interval_secs: Option<u64>,
    #[serde(default)]
    pub courier_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub director_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub per_arc_cooldown_secs: Option<u64>,
    #[serde(default)]
    pub courier_batch_size: Option<usize>,
    #[serde(default)]
    pub courier_batch_interval_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimCadenceStatus {
    pub preset: SimCadencePreset,
    pub world_tick_interval_secs: u64,
    pub courier_cooldown_secs: u64,
    pub director_cooldown_secs: u64,
    pub per_arc_cooldown_secs: u64,
    pub courier_batch_size: usize,
    pub courier_batch_interval_secs: u64,
    pub pending_courier_count: usize,
    pub courier_seconds_until_next: u64,
}

pub struct SidecarRuntime {
    pub world_pack: Arc<WorldPack>,
    pub kg: Arc<dyn KnowledgeGraphPort>,
    pub orchestrator: Arc<AgentOrchestrator>,
    pub debug_cb: Arc<dyn DebugCallbackPort>,
    journal: Arc<Mutex<Vec<SessionJournalEntry>>>,
    events_tx: broadcast::Sender<SessionJournalEntry>,
    outbound_cmd_tx: broadcast::Sender<Envelope<GameCommand>>,
    ack_tx: broadcast::Sender<CommandAckRecord>,
    watched_cb_tx: broadcast::Sender<WatchedActorCallbackRecord>,
    recent_acks: Mutex<Vec<CommandAckRecord>>,
    quest_templates: Mutex<QuestTemplateEngine>,
    sensory_triggers: Mutex<SensoryTriggerEngine>,
    memory_consolidation: Mutex<MemoryConsolidationEngine>,
    connected_clients: AtomicUsize,
    current_game_time: Mutex<f64>,
    world_loop_running: AtomicBool,
    world_loop_steps: AtomicU64,
    world_loop_seed: AtomicU64,
    world_loop_events: AtomicU64,
    world_loop_stop: Arc<Notify>,
    world_loop_meta: Mutex<OfflineWorldLoopMeta>,
    ai_life: Mutex<AiLifeLoopState>,
    world_sim: Mutex<world_sim::WorldSimEngine>,
    /// M27-1 (#512): Tamriel-wide 9-province macro geopolitics engine (invisible shadow arcs).
    geopolitics: Mutex<world_sim::TamrielGeopoliticsEngine>,
    pub sim_cadence: Arc<Mutex<SimCadenceConfig>>,
    pub courier_gate: Arc<Mutex<director_adapters::CourierGateState>>,
    pub consequence_director: Arc<consequence_engine::ConsequenceDirector>,
    pub archetypes: Arc<scenario_router::SkyrimArchetypeRegistry>,
    pub pending_scenarios: Arc<scenario_router::PendingScenarioQueue>,
    pub quest_lifecycle: Arc<Mutex<domain::QuestLifecycleEngine>>,
    pub player_quest_history: Arc<Mutex<Vec<String>>>,
    pub session_audit: Arc<dyn SessionAuditPort>,
    pub language_tracker: Arc<domain::LanguageTracker>,
    active_player_name: Arc<Mutex<Option<String>>>,
    game_stream_adapter: Arc<director_adapters::SkyrimGameStreamAdapter>,
    pub debug_gate: Arc<DebugGateState>,
    npc_llm_info: Mutex<LlmEndpointInfo>,
    director_llm_info: Mutex<LlmEndpointInfo>,
    /// M26-1 (journal#526): Bidirectional live Actor RefID <-> canonical world_pack BaseID alias maps.
    npc_ref_to_canonical: Mutex<std::collections::HashMap<String, String>>,
    npc_canonical_to_ref: Mutex<std::collections::HashMap<String, String>>,
    /// M28-1 (journal#565): Shared Android Companion Google TTS bridge (job stream + WAV upload).
    pub tts_bridge: Arc<adapter_tts::AndroidTtsBridge>,
    /// M28-2 (journal#566): Active Skyrim NPC dialogue session for the Mobile Companion Telegram-style chat tab.
    active_dialogue: Mutex<Option<ActiveDialogueSession>>,
    /// Counter of active `PlayerUtterance` turns currently in-flight so background radiant banter
    /// never hijacks an NPC mid-dialogue (even when speaking via PTT / mobile without opening vanilla menu).
    player_utterances_in_flight: std::sync::atomic::AtomicUsize,
    /// M34-1 (journal#644): Persistent per-NPC mobile chat transcript cache (hydrated from `NpcConversationStore`).
    dialogue_histories: Mutex<std::collections::HashMap<String, Vec<ChatBubble>>>,
    /// M35-3 (journal#647): Shared Public / Crowd Channel transcript when player shouts/speaks to nearby NPCs.
    public_chat_messages: Mutex<Vec<ChatBubble>>,
    /// M29-1 (journal#488): Active orchestrator-spawned NPCs with pre-authored branching dialogue trees.
    branching_npcs: Mutex<std::collections::HashMap<String, ActiveBranchingNpc>>,
    /// M29-2 (journal#540): Optional Morrowind/Fallout-style universal NPC mortality toggle.
    universal_mortality: std::sync::atomic::AtomicBool,
    /// M31-1 (journal#615): Real-time KG Read/Write/Create activity bus for live map pulses.
    kg_activity_bus: Arc<KgActivityBus>,
    /// M32-2 (journal#625): Active rumor propagation strategy (`DailyCron` default vs legacy `RoadHours`).
    rumor_propagation_mode: domain::RumorPropagationMode,
    /// M32-2 (journal#625): Last in-game day index processed by the daily rumor cron (`-1` = uninitialized).
    last_rumor_cron_day: AtomicI64,
    /// M35-4 (journal#652, #659): Arc key -> (slot_index, current_stage, quest_id, last_opened_title) for native Skyrim quests bound on reading courier letters.
    courier_quest_slots: Mutex<std::collections::HashMap<String, (u32, u32, String, String)>>,
    /// M37-3 (journal#687): Optional Live Realtime LLM endpoint metadata.
    live_llm_info: Mutex<Option<LlmEndpointInfo>>,
    /// M39-2 (journal#723): Optional ultra-low-latency streaming voice adapter.
    streaming_voice: Option<Arc<dyn domain::StreamingVoicePort>>,
    /// M42-3 (journal#771, #778): Optional real-time Voice-to-Voice RVC converter (Noop by default).
    voice_converter: Arc<dyn domain::VoiceConverterPort>,
    /// M51-3 (journal#909): Ring buffer of live & recent NPC behavioral action pipelines (`GET /api/behaviors/active`).
    behavior_pipelines: Mutex<Vec<domain::ActionPlanExecutionRecord>>,
    /// M59-2 (journal#1033, #1038): Optional durable SQLite Action Graph pipeline store (P-1 Port).
    pipeline_store: Option<Arc<dyn domain::ActionPipelineStorePort>>,
    /// M65-2 (journal#1146, #1148): Optional durable SQLite AI Artifact store (P-1 Port).
    artifact_store: Option<Arc<dyn domain::ArtifactStorePort>>,
    /// M70-1 (journal#1197, #1199): Live set of currently open game UI menus reported via
    /// `GameEvent::UiMenuStateChanged` (`GiftMenu`, `TweenMenu`, `InventoryMenu`, etc.).
    open_ui_menus: Mutex<std::collections::BTreeSet<String>>,
    /// M72-1 (journal#1215, #960): Active NPC companions currently following the player.
    active_companions: Mutex<std::collections::BTreeSet<String>>,
    /// Detached background Action Graph dispatcher (prevents HTTP/WS cancellation & WS read deadlocks).
    action_pipeline_tx:
        Mutex<Option<tokio::sync::mpsc::UnboundedSender<(domain::ActionGraphPlan, String)>>>,
}

/// Summary of one daily in-game rumor cron execution (M32-2 / journal#625).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyRumorCronTick {
    pub day_index: i64,
    pub game_time_hours: f64,
    pub new_grants_count: usize,
    pub reached_locations: Vec<String>,
    pub road_hops: Vec<(String, String)>,
}

/// Outcome returned when an NPC spreads word-of-mouth gossip, news, or honeypot bait
/// via `spread_word` / `seed_rumor` (Milestone 58 / journal#1013, #1015, #1018).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeededRumorOutcome {
    pub rumor_id: String,
    pub commit_id: String,
    pub topic: String,
    pub summary: String,
    pub rumor_kind: String,
    pub is_bait: bool,
    pub target_archetype: Option<String>,
    pub rendezvous_location: Option<String>,
    pub origin_location: String,
    pub seeder_npc_id: String,
    pub seeder_npc_name: String,
    pub witness_count: usize,
}

/// Outcome returned when a propagated honeypot bait rumor triggers a negotiable antagonist bite
/// (`WICourier` trap letter + non-hostile `PendingScenarioQueue` spawn + deferred quest, #1015, #1017).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RumorBiteOutcome {
    pub rumor_id: String,
    pub topic: String,
    pub hops_reached: u32,
    pub reached_locations: Vec<String>,
    pub archetype: String,
    pub antagonist_npc_id: String,
    pub antagonist_name: String,
    pub rendezvous_location: String,
    pub quest_id: String,
    pub arc_id: String,
    pub hostile_to_player: bool,
}

/// Thread-safe broadcast bus + bounded ring buffer of live Knowledge Graph activity pulses
/// (M31-1 / journal#615). Implements [`domain::KgActivitySink`] so [`domain::ObservingKnowledgeGraph`]
/// can push `Read` / `Write` / `Create` events directly into `SidecarRuntime` & SSE.
pub struct KgActivityBus {
    tx: broadcast::Sender<domain::KgActivityEvent>,
    recent: Mutex<std::collections::VecDeque<domain::KgActivityEvent>>,
    max_recent: usize,
}

impl KgActivityBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            recent: Mutex::new(std::collections::VecDeque::with_capacity(64)),
            max_recent: 60,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<domain::KgActivityEvent> {
        self.tx.subscribe()
    }

    pub fn recent(&self) -> Vec<domain::KgActivityEvent> {
        self.recent.lock().unwrap().iter().cloned().collect()
    }

    pub fn emit(&self, event: domain::KgActivityEvent) {
        {
            let mut guard = self.recent.lock().unwrap();
            if guard.len() >= self.max_recent {
                guard.pop_front();
            }
            guard.push_back(event.clone());
        }
        let _ = self.tx.send(event);
    }
}

impl Default for KgActivityBus {
    fn default() -> Self {
        Self::new()
    }
}

impl domain::KgActivitySink for KgActivityBus {
    fn on_activity(&self, event: domain::KgActivityEvent) {
        self.emit(event);
    }
}

#[cfg(test)]
mod m31_1_tests {
    use super::*;

    #[tokio::test]
    async fn m31_1_kg_activity_bus_observes_read_write_create_and_emits_callback() {
        let wp_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../worlds/skyrim/world_pack.json");
        let wp: WorldPack =
            serde_json::from_str(&std::fs::read_to_string(wp_path).unwrap()).unwrap();
        let wp = Arc::new(wp);
        let raw_kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let bus = Arc::new(KgActivityBus::new());
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            domain::ObservingKnowledgeGraph::new(raw_kg, bus.clone())
                .with_debug_callback(debug_cb.clone()),
        );
        let root = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let mut rx = bus.subscribe();
        let c1 = kg
            .append_commit(
                &root,
                12.0,
                "M31-1 Dragon Slain + Rumor Grant".into(),
                None,
                vec![
                    domain::GraphDelta::RecordWorldEvent(domain::WorldEvent {
                        id: "ev_m31_1_dragon".into(),
                        event_kind: "dragon_slain".into(),
                        actor_id: "player".into(),
                        location_id: "whiterun".into(),
                        game_time: 12.0,
                        summary: "Dragon slain outside Whiterun".into(),
                        significance: 1.0,
                        witnesses: vec!["0x0001A677".into()],
                        involved_factions: vec![],
                        propagation_radius: domain::PropagationRadius::Unbounded,
                        perception_channel: domain::PerceptionChannel::Sight,
                        perception_radius_meters: 40.0,
                        reputation_delta: 35.0,
                    }),
                    domain::GraphDelta::GrantAcl(domain::AclGrant {
                        node_id: "ev_m31_1_dragon".into(),
                        scope: domain::AclScope::Location("riverwood".into()),
                        known_since_game_time: 14.0,
                        certainty: 0.88,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::RumorViaRoad {
                            hops: 1,
                            origin_location: "whiterun".into(),
                            from_location: None,
                        }),
                    }),
                ],
            )
            .await
            .unwrap();

        let _ = kg
            .query_for_npc(&c1, &"0x0002BF9E".into(), 15.0)
            .await
            .unwrap();

        let ev_create = rx.try_recv().unwrap();
        let ev_write = rx.try_recv().unwrap();
        let ev_read = rx.try_recv().unwrap();
        assert_eq!(ev_create.op, domain::KgActivityOp::Create);
        assert_eq!(ev_write.op, domain::KgActivityOp::Write);
        assert_eq!(ev_read.op, domain::KgActivityOp::Read);
        assert_eq!(bus.recent().len(), 3);
    }
}

/// Active orchestrator-spawned NPC with a pre-authored branching dialogue tree (M29-1, journal#488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveBranchingNpc {
    pub tree_id: String,
    pub npc_name: String,
    pub archetype_id: String,
    pub base_form_id: String,
    pub role_label: String,
    pub location_id: String,
    pub out_of_sight_distance_m: f32,
    pub kg_knowledge_ids: Vec<String>,
    pub dialogue_tree: domain::BranchingDialogueTree,
    pub current_node_id: String,
}

/// Result of selecting a choice inside an active branching dialogue tree (M29-1, journal#488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchingChoiceResult {
    pub tree_id: String,
    pub npc_name: String,
    pub selected_node_id: String,
    pub selected_choice_id: String,
    pub next_node_id: Option<String>,
    pub next_speaker_text: Option<String>,
    pub next_choices: Vec<domain::DialogueBranchChoice>,
    pub quest_hook_id: Option<String>,
    pub rumor_node_id: Option<String>,
    pub mood_delta: i8,
    pub finished: bool,
}

/// Single chat bubble in the Mobile Companion Telegram-style NPC dialogue tab (M28-2 / journal#525).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatBubble {
    pub id: String,
    /// `"player"` or `"npc"`.
    pub sender: String,
    pub sender_name: String,
    pub text: String,
    /// `"speech"`, `"text"`, `"interact"`, or `"npc_reply"`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    pub timestamp_utc: String,
    pub game_time_hours: f64,
}

/// Currently active (or most recently opened) Skyrim NPC dialogue session synced to Mobile Companion (M28-2).
/// Public / Crowd Channel snapshot returned alongside `GET /api/dialogue/active` (M35-3 / journal#647).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublicChannelSnapshot {
    pub location_id: String,
    pub nearby_count: usize,
    pub nearby_names: Vec<String>,
    pub messages: Vec<ChatBubble>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveDialogueSession {
    pub npc_id: String,
    pub npc_name: String,
    pub location_id: String,
    pub opened_at_game_time: f64,
    pub active: bool,
    pub messages: Vec<ChatBubble>,
}

fn b64_encode_pcm(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode_pcm(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

/// Active LLM endpoint metadata exposed by `/api/dev/status` for the Desktop Launcher & Dashboard (M25-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmEndpointInfo {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

impl Default for LlmEndpointInfo {
    fn default() -> Self {
        Self {
            provider: "mock".into(),
            model: "mock".into(),
            base_url: None,
        }
    }
}

impl SidecarRuntime {
    pub fn new(
        world_pack: Arc<WorldPack>,
        kg: Arc<dyn KnowledgeGraphPort>,
        orchestrator: Arc<AgentOrchestrator>,
        debug_cb: Arc<dyn DebugCallbackPort>,
    ) -> Self {
        Self::new_with_audit(
            world_pack,
            kg,
            orchestrator,
            debug_cb,
            Arc::new(NoopSessionAuditPort),
        )
    }

    pub fn new_with_audit(
        world_pack: Arc<WorldPack>,
        kg: Arc<dyn KnowledgeGraphPort>,
        orchestrator: Arc<AgentOrchestrator>,
        debug_cb: Arc<dyn DebugCallbackPort>,
        session_audit: Arc<dyn SessionAuditPort>,
    ) -> Self {
        Self::new_with_audit_and_director_llm(
            world_pack,
            kg,
            orchestrator,
            debug_cb,
            session_audit,
            None,
        )
    }

    /// M25-1 (journal#491): Constructs `SidecarRuntime` with an optional independent `LLMPort`
    /// for `ConsequenceDirector` (falling back to `orchestrator.llm()` when `None`).
    pub fn new_with_audit_and_director_llm(
        world_pack: Arc<WorldPack>,
        kg: Arc<dyn KnowledgeGraphPort>,
        orchestrator: Arc<AgentOrchestrator>,
        debug_cb: Arc<dyn DebugCallbackPort>,
        session_audit: Arc<dyn SessionAuditPort>,
        director_llm: Option<Arc<dyn domain::LLMPort>>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        let (outbound_cmd_tx, _) = broadcast::channel(128);
        let (ack_tx, _) = broadcast::channel(128);
        let (watched_cb_tx, _) = broadcast::channel(128);
        let debug_token = std::env::var("MULTITOOL_DEBUG_TOKEN")
            .unwrap_or_else(|_| "dev-debug-token".to_string());
        let step_debug = std::env::var("MULTITOOL_STEP_DEBUG").ok().as_deref() == Some("1");
        let world_sim_catalog = world_sim::catalogs::catalog_for_game(&world_pack.game_id);
        let director_catalog = consequence_engine::catalog_for_game(&world_pack.game_id);
        let journal = Arc::new(Mutex::new(Vec::new()));
        let archetypes = Arc::new(scenario_router::SkyrimArchetypeRegistry::new());
        let pending_scenarios = Arc::new(scenario_router::PendingScenarioQueue::new());
        let active_player_name = Arc::new(Mutex::new(None));
        let quest_lifecycle = Arc::new(Mutex::new(domain::QuestLifecycleEngine::new()));
        let player_quest_history = Arc::new(Mutex::new(Vec::new()));
        let kg_adapter = Arc::new(director_adapters::SkyrimKgConsequenceAdapter {
            world_pack: Arc::clone(&world_pack),
            kg: Arc::clone(&kg),
            debug_cb: Arc::clone(&debug_cb),
            active_player_name: Arc::clone(&active_player_name),
            player_quest_history: Arc::clone(&player_quest_history),
        });
        let courier_gate = Arc::new(Mutex::new(director_adapters::CourierGateState::default()));
        let sim_cadence = Arc::new(Mutex::new(SimCadenceConfig::default()));
        let language_tracker = orchestrator.language_tracker();
        let game_stream_adapter = Arc::new(director_adapters::SkyrimGameStreamAdapter {
            outbound_cmd_tx: outbound_cmd_tx.clone(),
            events_tx: events_tx.clone(),
            journal: Arc::clone(&journal),
            debug_cb: Arc::clone(&debug_cb),
            archetypes: Arc::clone(&archetypes),
            pending_scenarios: Arc::clone(&pending_scenarios),
            quest_lifecycle: Arc::clone(&quest_lifecycle),
            session_audit: Arc::clone(&session_audit),
            courier_gate: Arc::clone(&courier_gate),
            language_tracker: Arc::clone(&language_tracker),
        });
        let llm_adapter = Arc::new(director_adapters::SkyrimLlmDirectorAdapter {
            llm: director_llm.unwrap_or_else(|| orchestrator.llm()),
            archetypes: Arc::clone(&archetypes),
            language_tracker: Arc::clone(&language_tracker),
            debug_cb: Arc::clone(&debug_cb),
        });
        let telemetry_adapter = Arc::new(director_adapters::SkyrimTelemetryAdapter {
            debug_cb: Arc::clone(&debug_cb),
            session_audit: Arc::clone(&session_audit),
        });
        let consequence_director = Arc::new(consequence_engine::ConsequenceDirector::new(
            director_catalog,
            kg_adapter,
            Arc::clone(&game_stream_adapter) as Arc<dyn consequence_engine::GameStreamAdapterPort>,
            llm_adapter,
            telemetry_adapter,
            consequence_engine::ConsequencePolicy::default(),
        ));
        let rumor_propagation_mode = orchestrator.rumor_propagation_mode();
        Self {
            world_pack,
            kg,
            orchestrator,
            debug_cb: Arc::clone(&debug_cb),
            journal,
            events_tx,
            outbound_cmd_tx,
            ack_tx,
            watched_cb_tx,
            recent_acks: Mutex::new(Vec::new()),
            quest_templates: Mutex::new(QuestTemplateEngine::new()),
            sensory_triggers: Mutex::new(SensoryTriggerEngine::default()),
            memory_consolidation: Mutex::new(MemoryConsolidationEngine::default()),
            connected_clients: AtomicUsize::new(0),
            current_game_time: Mutex::new(0.0),
            world_loop_running: AtomicBool::new(false),
            world_loop_steps: AtomicU64::new(0),
            world_loop_seed: AtomicU64::new(1),
            world_loop_events: AtomicU64::new(0),
            world_loop_stop: Arc::new(Notify::new()),
            world_loop_meta: Mutex::new(OfflineWorldLoopMeta::default()),
            ai_life: Mutex::new(AiLifeLoopState::default()),
            world_sim: Mutex::new(world_sim::WorldSimEngine::with_wall_clock_seed(
                world_sim_catalog,
            )),
            geopolitics: Mutex::new(world_sim::TamrielGeopoliticsEngine::new(0)),
            sim_cadence,
            courier_gate,
            consequence_director,
            archetypes,
            pending_scenarios,
            quest_lifecycle,
            player_quest_history,
            session_audit,
            language_tracker,
            active_player_name,
            game_stream_adapter,
            debug_gate: Arc::new(DebugGateState::new(debug_token, step_debug)),
            npc_llm_info: Mutex::new(LlmEndpointInfo::default()),
            director_llm_info: Mutex::new(LlmEndpointInfo::default()),
            npc_ref_to_canonical: Mutex::new(std::collections::HashMap::new()),
            npc_canonical_to_ref: Mutex::new(std::collections::HashMap::new()),
            tts_bridge: Arc::new(adapter_tts::AndroidTtsBridge::from_env(debug_cb)),
            active_dialogue: Mutex::new(None),
            player_utterances_in_flight: std::sync::atomic::AtomicUsize::new(0),
            dialogue_histories: Mutex::new(std::collections::HashMap::new()),
            public_chat_messages: Mutex::new(Vec::new()),
            branching_npcs: Mutex::new(std::collections::HashMap::new()),
            universal_mortality: std::sync::atomic::AtomicBool::new(
                std::env::var("SKYRIM_AI_UNIVERSAL_MORTALITY")
                    .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                    .unwrap_or(false),
            ),
            kg_activity_bus: Arc::new(KgActivityBus::new()),
            rumor_propagation_mode,
            last_rumor_cron_day: AtomicI64::new(-1),
            courier_quest_slots: Mutex::new(std::collections::HashMap::new()),
            live_llm_info: Mutex::new(None),
            streaming_voice: None,
            voice_converter: Arc::new(domain::NoopVoiceConverter),
            behavior_pipelines: Mutex::new(Vec::new()),
            pipeline_store: None,
            artifact_store: None,
            open_ui_menus: Mutex::new(std::collections::BTreeSet::new()),
            active_companions: Mutex::new(std::collections::BTreeSet::new()),
            action_pipeline_tx: Mutex::new(None),
        }
    }

    /// Returns the sorted list of currently open game UI menus (M70-1, journal#1197).
    pub fn open_ui_menus(&self) -> Vec<String> {
        self.open_ui_menus
            .lock()
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns the sorted list of active companion NPC IDs currently following the player (M72-1, journal#1215).
    pub fn active_companions(&self) -> Vec<String> {
        self.active_companions
            .lock()
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn with_pipeline_store(
        mut self,
        store: Arc<dyn domain::ActionPipelineStorePort>,
    ) -> Self {
        self.pipeline_store = Some(store);
        self
    }

    pub fn with_artifact_store(
        mut self,
        store: Arc<dyn domain::ArtifactStorePort>,
    ) -> Self {
        self.artifact_store = Some(store);
        self
    }

    /// Lists crafted AI artifacts from the durable SQLite registry (M65-2).
    pub fn list_artifacts(&self, limit: usize) -> Vec<domain::ArtifactInstance> {
        self.artifact_store
            .as_ref()
            .and_then(|s| s.list_artifacts(limit).ok())
            .unwrap_or_default()
    }

    /// Loads a single crafted AI artifact by `artifact_id` (M65-2).
    pub fn get_artifact(&self, artifact_id: &str) -> Option<domain::ArtifactInstance> {
        self.artifact_store
            .as_ref()
            .and_then(|s| s.get_artifact(artifact_id).ok())
            .flatten()
    }

    /// Adapter-only `SkyrimArtifactVisualMapper` (P-1: zero Skyrim FormIDs in `domain`).
    /// Maps game-agnostic `ArtifactCatalog` `template_id`s to verified vanilla `Skyrim.esm` FormIDs.
    pub fn skyrim_artifact_base_form_id(template_id: &str) -> &'static str {
        match template_id.trim().to_ascii_lowercase().as_str() {
            "staff_arcane_link" | "staff_wooden_simple" => "0x000BE121", // Staff of Magelight (non-hostile)
            "staff_noble_runic" => "0x000BE123",                         // Staff of Mending (non-hostile)
            "soul_gem_greater" => "0x0002E4F4",                          // SoulGemGreater
            "soul_gem_petty" => "0x0002E4E2",                            // SoulGemPetty
            "gem_sapphire_fine" => "0x00063B44",                         // GemSapphire
            "ring_gold_enchanted" => "0x0001CF2B",                       // GoldRing
            "amulet_arcane" => "0x000877F1",                             // GoldAmulet
            "sword_iron_cheap" => "0x00012EB7",                          // IronSword
            "sword_steel_fine" => "0x00013989",                          // SteelSword
            "sword_ebony_legendary" => "0x000139B1",                     // EbonySword
            "axe_steel_standard" => "0x00013983",                        // SteelWarAxe
            "dagger_silver_fine" => "0x00013986",                        // SteelDagger
            "scroll_arcane_seal" => "0x000A44AA",                        // Scroll
            "book_bound_tome" => "0x0001B00B",                           // Book
            "potion_elixir_fine" => "0x0003EAE3",                        // Potion
            _ => "0x000BE121",
        }
    }

    /// Routes a player utterance through a player-owned `RemoteNpcLink` AI artifact (e.g.
    /// Communication Staff) directly to `artifact.linked_actor_id` regardless of physical distance,
    /// injecting remote-link context and returning the target NPC's reply + TTS audio (M65-2).
    pub async fn handle_remote_artifact_utterance(
        &self,
        artifact_id: &str,
        text: &str,
        mode: domain::InputMode,
    ) -> DomainResult<serde_json::Value> {
        let Some(artifact) = self.get_artifact(artifact_id) else {
            return Err(domain::DomainError::EntityNotFound(format!(
                "artifact_not_found:{artifact_id}"
            )));
        };
        if !artifact.owner_actor_id.eq_ignore_ascii_case("player") {
            return Err(domain::DomainError::ActionRejected(format!(
                "artifact_not_owned_by_player:{artifact_id} (owner={})",
                artifact.owner_actor_id
            )));
        }
        if !artifact.has_remote_npc_link() {
            return Err(domain::DomainError::ActionRejected(format!(
                "artifact_has_no_remote_npc_link:{artifact_id}"
            )));
        }
        let Some(target_npc_id) = artifact.linked_actor_id.clone() else {
            return Err(domain::DomainError::ActionRejected(format!(
                "artifact_not_attuned:{artifact_id} (aim at an NPC and tap cast first)"
            )));
        };

        let remote_text = format!(
            "[УДАЛЁННАЯ МАГИЧЕСКАЯ СВЯЗЬ через зачарованный предмет «{}» — собеседник говорит с тобой на расстоянии]: {}",
            artifact.display_name,
            text.trim()
        );
        let gt = self.current_game_time();
        let ev = GameEvent::PlayerUtterance {
            npc_id: target_npc_id.clone(),
            text: remote_text,
            mode,
            scene: domain::SceneContext {
                location_id: "remote_arcane_link".into(),
                weather: Some("Clear".into()),
                game_time_hours: gt,
                player_activity: Some(format!("speaking via {}", artifact.display_name)),
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
        };
        let cmds = self.process_game_event(ev).await?;
        let mut reply_text = String::new();
        let mut audio_path: Option<String> = None;
        for cmd in cmds {
            if let GameCommand::NpcSpeak {
                ref text,
                audio_path: ref ap,
                ..
            } = cmd
            {
                reply_text = text.clone();
                if ap.is_some() {
                    audio_path = ap.clone();
                }
            }
            let _ = self.push_game_command(cmd).await;
        }
        if let Some(ref store) = self.artifact_store {
            let _ = store.decrement_artifact_charges(artifact_id);
        }
        self.debug_cb
            .emit(
                "artifact:remote_call_routed",
                serde_json::json!({
                    "artifact_id": artifact.artifact_id,
                    "display_name": artifact.display_name,
                    "target_npc_id": target_npc_id,
                    "transcript": text.trim(),
                    "reply_len": reply_text.len(),
                    "has_audio": audio_path.is_some(),
                }),
            )
            .await;
        Ok(serde_json::json!({
            "ok": true,
            "route": "artifact_remote_link",
            "artifact_id": artifact.artifact_id,
            "artifact_name": artifact.display_name,
            "npc_id": target_npc_id,
            "transcript": text.trim(),
            "reply_text": reply_text,
            "audio_path": audio_path,
        }))
    }

    pub fn with_streaming_voice(mut self, adapter: Arc<dyn domain::StreamingVoicePort>) -> Self {
        self.streaming_voice = Some(adapter);
        self
    }

    pub fn with_voice_converter(mut self, converter: Arc<dyn domain::VoiceConverterPort>) -> Self {
        self.voice_converter = converter;
        self
    }

    pub fn voice_converter_enabled(&self) -> bool {
        self.voice_converter.is_enabled()
    }

    pub fn has_streaming_voice(&self) -> bool {
        self.streaming_voice.is_some()
    }

    pub async fn set_live_llm_info(&self, info: LlmEndpointInfo) {
        if let Ok(mut g) = self.live_llm_info.lock() {
            *g = Some(info);
        }
    }

    pub fn live_llm_info(&self) -> LlmEndpointInfo {
        self.live_llm_info
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| self.llm_info().0)
    }

    pub async fn handle_streaming_voice_turn(
        &self,
        wav_bytes: &[u8],
    ) -> DomainResult<serde_json::Value> {
        let Some(streaming) = self.streaming_voice.clone() else {
            return Err(domain::DomainError::LlmError(
                "streaming_voice adapter not configured".into(),
            ));
        };

        let started = std::time::Instant::now();
        let gt = self.current_game_time();
        let head = self.ensure_head(gt).await?;

        let active_session = self.validated_active_dialogue().await;
        let (route, target_npc_id, _target_npc_name, location_id) = if let Some(sess) = active_session
        {
            (
                "dialogue_1on1_stream",
                sess.npc_id,
                sess.npc_name,
                sess.location_id,
            )
        } else {
            let circle = self.select_economy_circle();
            let first = circle.into_iter().next().ok_or_else(|| {
                domain::DomainError::EntityNotFound("no_nearby_living_npc_for_stream".into())
            })?;
            (
                "public_crowd_stream",
                first.npc_id,
                first.npc_name,
                first.location_id,
            )
        };

        let scene = domain::SceneContext {
            location_id: location_id.clone(),
            weather: Some("Clear".into()),
            game_time_hours: gt,
            player_activity: if route == "public_crowd_stream" {
                Some("speaking to nearby crowd".into())
            } else {
                None
            },
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        let (npc, req) = self
            .orchestrator
            .build_streaming_voice_request(&head, &target_npc_id, &scene)
            .await?;

        let stream_id = format!("str_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let _ = self
            .push_game_command(GameCommand::NpcAudioStreamStart {
                stream_id: stream_id.clone(),
                npc_id: npc.id.clone(),
                npc_name: npc.name.clone(),
                sample_rate: 24_000,
                priority: true,
            })
            .await;

        self.debug_cb
            .emit(
                "voice:stream_started",
                serde_json::json!({
                    "stream_id": stream_id,
                    "route": route,
                    "npc_id": npc.id,
                    "npc_name": npc.name,
                    "model": streaming.active_model(),
                }),
            )
            .await;

        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let out_tx = self.outbound_cmd_tx.clone();
        let debug_cb_fwd = self.debug_cb.clone();
        let sid_fwd = stream_id.clone();
        let npc_id_fwd = npc.id.clone();
        let rvc_converter = self.voice_converter.clone();
        let npc_voice_type = self
            .orchestrator
            .live_perception()
            .get_fresh(&npc.id)
            .and_then(|o| o.voice_type)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                npc.voice_profile
                    .as_ref()
                    .map(|vp| vp.voice_id.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| {
                if npc.name.to_ascii_lowercase().contains("guard") {
                    "maleguard".to_string()
                } else if npc.gender.to_ascii_lowercase().starts_with('f') {
                    "femalenord".to_string()
                } else {
                    "malenord".to_string()
                }
            });
        let rvc_lang = self.language_tracker.effective().effective_code;
        if rvc_converter.is_enabled() {
            self.debug_cb
                .emit(
                    "voice:rvc_pipeline_active",
                    serde_json::json!({
                        "route": route,
                        "npc_id": npc.id,
                        "voice_type": npc_voice_type,
                        "rvc_url": rvc_converter.endpoint_url().unwrap_or("custom"),
                        "enabled": true,
                    }),
                )
                .await;
        }
        let vt_fwd = npc_voice_type.clone();
        let lang_fwd = rvc_lang.clone();
        let forward_task = tokio::spawn(async move {
            let mut forwarded = 0usize;
            while let Some(pcm_b64) = chunk_rx.recv().await {
                let final_b64 = if rvc_converter.is_enabled() {
                    if let Some(raw_pcm) = b64_decode_pcm(&pcm_b64) {
                        match rvc_converter
                            .convert_pcm_chunk(&npc_id_fwd, &vt_fwd, &lang_fwd, 24_000, &raw_pcm)
                            .await
                        {
                            Ok(converted) if !converted.is_empty() => b64_encode_pcm(&converted),
                            _ => pcm_b64,
                        }
                    } else {
                        pcm_b64
                    }
                } else {
                    pcm_b64
                };
                forwarded += 1;
                if forwarded == 1 {
                    let ttfa = started.elapsed().as_millis() as u64;
                    debug_cb_fwd
                        .emit(
                            "voice:stream_first_chunk_pushed",
                            serde_json::json!({
                                "stream_id": sid_fwd,
                                "npc_id": npc_id_fwd,
                                "ttfa_ms": ttfa,
                            }),
                        )
                        .await;
                }
                let _ = out_tx.send(Envelope::new(
                    gt,
                    GameCommand::NpcAudioStreamChunk {
                        stream_id: sid_fwd.clone(),
                        pcm_b64: final_b64,
                    },
                ));
            }
            forwarded
        });

        let sink: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |b64| {
            let _ = chunk_tx.send(b64);
        });
        let outcome = streaming.stream_audio_turn(req, wav_bytes, sink).await;
        let forwarded_chunks = forward_task.await.unwrap_or(0);

        let outcome = match outcome {
            Ok(o) => o,
            Err(e) => {
                let _ = self
                    .push_game_command(GameCommand::NpcAudioStreamEnd {
                        stream_id: stream_id.clone(),
                        npc_id: npc.id.clone(),
                        npc_name: npc.name.clone(),
                        transcript: String::new(),
                    })
                    .await;
                return Err(e);
            }
        };

        let _ = self
            .push_game_command(GameCommand::NpcAudioStreamEnd {
                stream_id: stream_id.clone(),
                npc_id: npc.id.clone(),
                npc_name: npc.name.clone(),
                transcript: outcome.reply_text.clone(),
            })
            .await;

        let (next_commit, action_cmds) = self
            .orchestrator
            .commit_streaming_voice_turn(
                &head,
                &npc,
                &scene,
                &outcome.user_transcript,
                &outcome.reply_text,
                &outcome.tool_calls,
            )
            .await?;
        for cmd in action_cmds {
            let _ = self.push_game_command(cmd).await;
        }

        let total_ms = started.elapsed().as_millis() as u64;
        self.debug_cb
            .emit(
                "voice:stream_completed",
                serde_json::json!({
                    "stream_id": stream_id,
                    "route": route,
                    "npc_id": npc.id,
                    "chunks_sent": forwarded_chunks,
            "chunks_forwarded": forwarded_chunks,
                    "ttfa_ms": outcome.ttfa_ms,
                    "total_ms": total_ms,
                    "tool_calls": outcome.tool_calls.len(),
                }),
            )
            .await;

        Ok(serde_json::json!({
            "ok": true,
            "route": route,
            "stream_id": stream_id,
            "npc_id": npc.id,
            "npc_name": npc.name,
            "transcript": outcome.user_transcript,
            "reply_text": outcome.reply_text,
            "chunks_sent": forwarded_chunks,
            "chunks_forwarded": forwarded_chunks,
            "ttfa_ms": outcome.ttfa_ms,
            "total_ms": total_ms,
            "commit_id": next_commit,
        }))
    }

    /// M32-2 (journal#625): Configures the active rumor propagation mode (`DailyCron` default).
    pub fn with_rumor_propagation_mode(mut self, mode: domain::RumorPropagationMode) -> Self {
        self.rumor_propagation_mode = mode;
        self
    }

    /// M32-2 (journal#625): Returns the active rumor propagation mode.
    pub fn rumor_propagation_mode(&self) -> domain::RumorPropagationMode {
        self.rumor_propagation_mode
    }

    /// M32-2 (journal#625): Executes the Daily In-Game Rumor Cron sequentially for every newly
    /// crossed 24h in-game day boundary (`1 graph edge = 1 in-game day`), emitting
    /// `rumor:daily_cron_tick` and streaming city-to-city road-edge `WRITE` pulses to the map.
    pub async fn run_daily_rumor_cron_if_needed(
        &self,
        new_game_time_hours: f64,
    ) -> DomainResult<Vec<DailyRumorCronTick>> {
        let mut head = self.ensure_head(new_game_time_hours).await?;
        let new_day = domain::game_day_index(new_game_time_hours);

        if self.rumor_propagation_mode == domain::RumorPropagationMode::RoadHours {
            let (next, grants) = self
                .orchestrator
                .advance_time_and_propagate(&head, new_game_time_hours)
                .await?;
            if !grants.is_empty() {
                self.record_journal(
                    Some(next.clone()),
                    "rumor_propagated",
                    format!(
                        "Time t={new_game_time_hours:.1}h: {} new rumor ACL grants",
                        grants.len()
                    ),
                    serde_json::to_value(&grants).unwrap_or_default(),
                );
                let _ = self
                    .evaluate_seeded_rumor_bites(&next, new_game_time_hours)
                    .await;
            }
            return Ok(Vec::new());
        }

        let prev_day = self.last_rumor_cron_day.load(Ordering::SeqCst);
        if prev_day < 0 {
            self.last_rumor_cron_day.store(new_day, Ordering::SeqCst);
            let (next, grants) = self
                .orchestrator
                .advance_time_and_propagate(&head, new_game_time_hours)
                .await?;
            if !grants.is_empty() {
                self.record_journal(
                    Some(next),
                    "rumor_propagated",
                    format!(
                        "Day {new_day} baseline (t={new_game_time_hours:.1}h): {} initial ACL grant(s)",
                        grants.len()
                    ),
                    serde_json::to_value(&grants).unwrap_or_default(),
                );
            }
            return Ok(Vec::new());
        }

        if new_day <= prev_day {
            return Ok(Vec::new());
        }

        let mut ticks = Vec::new();
        let start_day = (prev_day + 1).max(new_day - 13);
        for day in start_day..=new_day {
            let day_time = (day as f64) * domain::GAME_HOURS_PER_DAY;
            let (next_head, grants) = self
                .orchestrator
                .advance_time_and_propagate(&head, day_time)
                .await?;
            head = next_head.clone();
            self.last_rumor_cron_day.store(day, Ordering::SeqCst);

            let mut reached_locations = Vec::new();
            let mut road_hops = Vec::new();
            for g in &grants {
                if let AclScope::Location(loc) = &g.scope {
                    if !reached_locations.contains(loc) {
                        reached_locations.push(loc.clone());
                    }
                    if let Some(domain::EpistemicProvenance::RumorViaRoad {
                        from_location: Some(prev),
                        ..
                    }) = &g.provenance
                    {
                        let pair = (prev.clone(), loc.clone());
                        if !road_hops.contains(&pair) {
                            road_hops.push(pair);
                        }
                    }
                }
            }
            reached_locations.sort();

            let tick = DailyRumorCronTick {
                day_index: day,
                game_time_hours: day_time,
                new_grants_count: grants.len(),
                reached_locations: reached_locations.clone(),
                road_hops: road_hops.clone(),
            };
            self.debug_cb
                .emit(
                    "rumor:daily_cron_tick",
                    serde_json::to_value(&tick).unwrap_or_default(),
                )
                .await;

            if !grants.is_empty() {
                self.record_journal(
                    Some(next_head),
                    "rumor_daily_cron",
                    format!(
                        "Daily Rumor Cron Day {day} (t={day_time:.0}h): {} grant(s) -> [{}]",
                        grants.len(),
                        reached_locations.join(", ")
                    ),
                    serde_json::to_value(&tick).unwrap_or_default(),
                );
                self.push_overlay_event(
                    "rumor",
                    "Daily Rumor Cron",
                    format!(
                        "Day {day}: rumors reached {} settlement(s): {}",
                        reached_locations.len(),
                        reached_locations.join(", ")
                    ),
                    format!("day={day} t={day_time:.0}h"),
                    day_time,
                )
                .await;
            }
            ticks.push(tick);
        }

        let _ = self
            .evaluate_seeded_rumor_bites(&head, new_game_time_hours)
            .await;

        Ok(ticks)
    }

    /// M31-1 (journal#615): Attaches a shared [`KgActivityBus`] wired to [`domain::ObservingKnowledgeGraph`].
    pub fn with_kg_activity_bus(mut self, bus: Arc<KgActivityBus>) -> Self {
        self.kg_activity_bus = bus;
        self
    }

    /// M31-1 (journal#615): Subscribes to live KG Read/Write/Create pulses for SSE streaming.
    pub fn subscribe_kg_activity(&self) -> broadcast::Receiver<domain::KgActivityEvent> {
        self.kg_activity_bus.subscribe()
    }

    /// M31-1 (journal#615): Returns recent KG activity pulses (bounded ring buffer, newest last).
    pub fn recent_kg_activity(&self) -> Vec<domain::KgActivityEvent> {
        self.kg_activity_bus.recent()
    }

    /// M31-1 (journal#615): Emits a KG activity pulse directly on the runtime bus.
    pub fn emit_kg_activity(&self, event: domain::KgActivityEvent) {
        self.kg_activity_bus.emit(event);
    }

    /// Returns the shared [`KgActivityBus`] handle.
    pub fn kg_activity_bus(&self) -> Arc<KgActivityBus> {
        Arc::clone(&self.kg_activity_bus)
    }

    /// Returns whether Morrowind/Fallout-style universal NPC mortality is enabled (M29-2, #540).
    pub fn universal_mortality(&self) -> bool {
        self.universal_mortality
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Toggles universal NPC mortality, pushes `GameCommand::SetUniversalMortality` to SKSE,
    /// and emits `world:universal_mortality_toggled` (M29-2, journal#540).
    pub async fn set_universal_mortality(&self, enabled: bool) -> (bool, usize) {
        self.universal_mortality
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        let cmd = GameCommand::SetUniversalMortality {
            request_id: format!("req_mort_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            enabled,
        };
        let receivers = self.push_game_command(cmd).await;
        self.debug_cb
            .emit(
                "world:universal_mortality_toggled",
                serde_json::json!({
                    "enabled": enabled,
                    "pushed_to_game": receivers > 0,
                }),
            )
            .await;
        (enabled, receivers)
    }

    /// M29-1 (journal#488): Spawns a road/ambient or quest NPC out of the player's line of sight
    /// with a pre-authored 3-level branching dialogue tree grounded in live KG knowledge.
    pub async fn spawn_branching_npc(
        &self,
        npc_name: String,
        archetype_id: String,
        role_label: String,
        location_id: String,
        rumor_headline: String,
        kg_knowledge_ids: Vec<String>,
        quest_hook_id: Option<String>,
        out_of_sight_distance_m: Option<f32>,
    ) -> Result<ActiveBranchingNpc, String> {
        let encounter_id = format!("bnpc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let dir = consequence_engine::build_branching_encounter_npc(
            &encounter_id,
            &npc_name,
            &archetype_id,
            &role_label,
            &location_id,
            &rumor_headline,
            kg_knowledge_ids.clone(),
            quest_hook_id,
        );
        let (domain_tree, dist_m) = match dir {
            consequence_engine::GameDirective::SpawnBranchingNpc {
                dialogue_tree,
                out_of_sight_distance_m: default_dist,
                ..
            } => {
                let domain_tree = domain::BranchingDialogueTree {
                    tree_id: dialogue_tree.tree_id,
                    greeting: dialogue_tree.greeting,
                    root_node_id: dialogue_tree.root_node_id,
                    nodes: dialogue_tree
                        .nodes
                        .into_iter()
                        .map(|n| domain::DialogueBranchNode {
                            node_id: n.node_id,
                            speaker_text: n.speaker_text,
                            choices: n
                                .choices
                                .into_iter()
                                .map(|c| domain::DialogueBranchChoice {
                                    choice_id: c.choice_id,
                                    player_label: c.player_label,
                                    next_node_id: c.next_node_id,
                                    quest_hook_id: c.quest_hook_id,
                                    mood_delta: c.mood_delta,
                                    rumor_node_id: c.rumor_node_id,
                                })
                                .collect(),
                        })
                        .collect(),
                };
                (
                    domain_tree,
                    out_of_sight_distance_m.unwrap_or(default_dist).clamp(24.0, 50.0),
                )
            }
            _ => return Err("unexpected directive variant".into()),
        };

        let base_form_id = self.archetypes.resolve_actor(&archetype_id);
        let nodes_count = domain_tree.nodes.len();
        let active = ActiveBranchingNpc {
            tree_id: domain_tree.tree_id.clone(),
            npc_name: npc_name.clone(),
            archetype_id: archetype_id.clone(),
            base_form_id: base_form_id.clone(),
            role_label: role_label.clone(),
            location_id: location_id.clone(),
            out_of_sight_distance_m: dist_m,
            kg_knowledge_ids: kg_knowledge_ids.clone(),
            current_node_id: domain_tree.root_node_id.clone(),
            dialogue_tree: domain_tree.clone(),
        };

        if let Ok(mut map) = self.branching_npcs.lock() {
            map.insert(active.tree_id.clone(), active.clone());
        }

        let _gt = self.current_game_time();
        let cmd = GameCommand::SpawnBranchingNpc {
            request_id: format!("req_bnpc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            npc_name: npc_name.clone(),
            base_form_id,
            archetype_id: archetype_id.clone(),
            role_label,
            location_id: location_id.clone(),
            out_of_sight_distance_m: dist_m,
            dialogue_tree: domain_tree,
            kg_knowledge_ids: kg_knowledge_ids.clone(),
        };
        let _ = self.push_game_command(cmd).await;
        self.debug_cb
            .emit(
                "dialogue:branching_npc_spawned",
                serde_json::json!({
                    "tree_id": active.tree_id,
                    "npc_name": npc_name,
                    "archetype_id": archetype_id,
                    "location_id": location_id,
                    "nodes_count": nodes_count,
                    "kg_knowledge_count": kg_knowledge_ids.len(),
                    "out_of_sight_distance_m": dist_m,
                }),
            )
            .await;

        Ok(active)
    }

    /// Lists all active orchestrator-spawned branching-dialogue NPCs (M29-1).
    pub fn list_branching_npcs(&self) -> Vec<ActiveBranchingNpc> {
        self.branching_npcs
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// M29-1 (journal#488): Steps through a pre-authored branching dialogue tree when the
    /// player chooses a reply option (from SKSE native choice UI or Companion/Dashboard).
    pub async fn select_branching_choice(
        &self,
        tree_id: &str,
        node_id: &str,
        choice_id: &str,
    ) -> Result<BranchingChoiceResult, String> {
        let result = {
            let mut map = self
                .branching_npcs
                .lock()
                .map_err(|_| "branching_npcs lock poisoned".to_string())?;
            let entry = map
                .get_mut(tree_id)
                .ok_or_else(|| format!("unknown branching dialogue tree '{tree_id}'"))?;
            let node = entry
                .dialogue_tree
                .nodes
                .iter()
                .find(|n| n.node_id == node_id)
                .ok_or_else(|| format!("unknown node '{node_id}' in tree '{tree_id}'"))?;
            let choice = node
                .choices
                .iter()
                .find(|c| c.choice_id == choice_id)
                .ok_or_else(|| format!("unknown choice '{choice_id}' in node '{node_id}'"))?
                .clone();

            let (next_speaker_text, next_choices, finished) =
                if let Some(ref next_id) = choice.next_node_id {
                    if let Some(next_node) = entry
                        .dialogue_tree
                        .nodes
                        .iter()
                        .find(|n| &n.node_id == next_id)
                    {
                        entry.current_node_id = next_id.clone();
                        (
                            Some(next_node.speaker_text.clone()),
                            next_node.choices.clone(),
                            false,
                        )
                    } else {
                        (None, Vec::new(), true)
                    }
                } else {
                    (None, Vec::new(), true)
                };

            BranchingChoiceResult {
                tree_id: tree_id.to_string(),
                npc_name: entry.npc_name.clone(),
                selected_node_id: node_id.to_string(),
                selected_choice_id: choice_id.to_string(),
                next_node_id: choice.next_node_id.clone(),
                next_speaker_text,
                next_choices,
                quest_hook_id: choice.quest_hook_id.clone(),
                rumor_node_id: choice.rumor_node_id.clone(),
                mood_delta: choice.mood_delta,
                finished,
            }
        };

        self.debug_cb
            .emit(
                "dialogue:branching_choice_selected",
                serde_json::json!({
                    "tree_id": result.tree_id,
                    "node_id": result.selected_node_id,
                    "choice_id": result.selected_choice_id,
                    "next_node_id": result.next_node_id,
                    "quest_hook_id": result.quest_hook_id,
                }),
            )
            .await;

        Ok(result)
    }

    /// Replaces the default `AndroidTtsBridge` so `SidecarRuntime` and `CompositeTtsAdapter`
    /// share the exact same pending-job map and worker-online flag (M28-1).
    pub fn with_tts_bridge(mut self, bridge: Arc<adapter_tts::AndroidTtsBridge>) -> Self {
        self.tts_bridge = bridge;
        self
    }

    /// Records active NPC and ConsequenceDirector LLM metadata and emits `llm:dual_role_configured` (M25-1).
    pub async fn set_llm_info(&self, npc: LlmEndpointInfo, director: LlmEndpointInfo) {
        if let Ok(mut g) = self.npc_llm_info.lock() {
            *g = npc.clone();
        }
        if let Ok(mut g) = self.director_llm_info.lock() {
            *g = director.clone();
        }
        self.debug_cb
            .emit(
                "llm:dual_role_configured",
                serde_json::json!({
                    "npc_llm": npc,
                    "director_llm": director,
                }),
            )
            .await;
    }

    /// Returns `(npc_llm_info, director_llm_info)`.
    pub fn llm_info(&self) -> (LlmEndpointInfo, LlmEndpointInfo) {
        let npc = self
            .npc_llm_info
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let dir = self
            .director_llm_info
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        (npc, dir)
    }

    /// M19-3: High-level declarative quest authoring handle (routes `AuthorQuest` through
    /// `SkyrimGameStreamAdapter` so `opening_directives`, deferred spawns, and callbacks are unified).
    pub async fn author_quest(
        &self,
        blueprint: consequence_engine::QuestBlueprint,
    ) -> DomainResult<usize> {
        let gt = self.current_game_time();
        let dir = consequence_engine::GameDirective::AuthorQuest(Box::new(blueprint));
        self.game_stream_adapter
            .materialize_directive(&dir, gt)
            .await;
        Ok(1)
    }

    /// M19-3: Lists all declarative multi-stage quests tracked by `QuestLifecycleEngine`.
    pub fn list_lifecycle_quests(&self) -> Vec<domain::TrackedQuest> {
        self.quest_lifecycle
            .lock()
            .map(|e| e.list_quests().into_iter().cloned().collect())
            .unwrap_or_default()
    }

    /// M19-3: Lists recent player quests (vanilla Skyrim + AI-authored) visible to the Orchestrator.
    pub fn list_player_quest_history(&self) -> Vec<String> {
        self.player_quest_history
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }

    fn record_player_quest_history(&self, entry: String) {
        if let Ok(mut list) = self.player_quest_history.lock() {
            if list.last().map(|s| s == &entry).unwrap_or(false) {
                return;
            }
            list.push(entry);
            if list.len() > 40 {
                let excess = list.len() - 40;
                list.drain(0..excess);
            }
        }
    }

    /// M19-3: Evaluates a live player action or quest completion in the background via
    /// `ConsequenceDirector` (respecting `ConsequencePolicy` cooldown & significance).
    fn spawn_director_signal(&self, signal: consequence_engine::InboundWorldSignal) {
        let director = Arc::clone(&self.consequence_director);
        tokio::spawn(async move {
            if let Err(err) = director.evaluate_signal(&signal, None, None, false).await {
                tracing::warn!(error = %err, signal_id = %signal.signal_id, "Background ConsequenceDirector evaluation failed");
            }
        });
    }

    /// M19-3: Handles reactive `QuestLifecycleEngine` transitions (dispatches stage spawns,
    /// commits aftermath to Save-DAG KG, notifies native HUD, and emits planned callbacks).
    async fn handle_quest_lifecycle_transitions(
        &self,
        transitions: Vec<domain::QuestTransitionEvent>,
        game_time_hours: f64,
    ) {
        use consequence_engine::GameStreamAdapterPort;
        let head_commit = self.kg.head().await.ok().flatten();
        for tr in transitions {
            let tr_raw = serde_json::to_string(&tr).unwrap_or_else(|_| "{}".into());
            match tr {
                domain::QuestTransitionEvent::Activated {
                    quest_id,
                    title,
                    stage_id,
                    stage_summary,
                    on_enter_spawns,
                } => {
                    let _ = self
                        .session_audit
                        .append(NewAuditRecord {
                            game_time_hours,
                            commit_id: head_commit.clone(),
                            correlation_id: Some(quest_id.clone()),
                            stream_kind: AuditStreamKind::QuestLifecycle,
                            source: "quest_lifecycle".into(),
                            summary: format!("Quest activated: {title} ({stage_id})"),
                            raw_json: tr_raw,
                        })
                        .await;
                    self.debug_cb
                        .emit(
                            "quest:activated",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "stage_id": stage_id,
                                "stage_summary": stage_summary,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    self.record_player_quest_history(format!("[ACTIVE AI QUEST] '{title}' ({quest_id})"));
                    self.record_journal(
                        None,
                        "quest_activated",
                        format!("[QUEST STARTED] {title} — {stage_summary}"),
                        serde_json::json!({
                            "quest_id": quest_id,
                            "title": title,
                            "stage_id": stage_id,
                            "stage_summary": stage_summary,
                        }),
                    );
                    self.push_overlay_event(
                        "quest",
                        &title,
                        format!("Quest Started: {title} — {stage_summary}"),
                        format!("Stage {stage_id}"),
                        game_time_hours,
                    )
                    .await;
                    let _ = self
                        .push_game_command(GameCommand::ShowNotification {
                            text: format!("[QUEST] Started: {title} - {stage_summary}"),
                        })
                        .await;
                    // M24-4 (#460): Bind active quest into native Skyrim QUST slot (0..16).
                    let (slot_idx, quest_summary, target_loc) = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| {
                            e.get_quest(&quest_id).map(|q| {
                                (
                                    q.native_slot.unwrap_or(0),
                                    q.blueprint.summary.clone(),
                                    q.blueprint.location_id.clone(),
                                )
                            })
                        })
                        .unwrap_or((0, stage_summary.clone(), "whiterun".into()));
                    let _ = self
                        .push_game_command(GameCommand::BindNativeQuestSlot {
                            request_id: format!(
                                "req_qbind_{}",
                                &uuid::Uuid::new_v4().simple().to_string()[..8]
                            ),
                            quest_id: quest_id.clone(),
                            slot_index: slot_idx,
                            title: title.clone(),
                            summary: quest_summary,
                            objective_text: stage_summary.clone(),
                            target_location_id: target_loc.clone(),
                        })
                        .await;
                    self.debug_cb
                        .emit(
                            "quest_dag:native_slot_bound",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "slot_index": slot_idx,
                                "title": title,
                                "stage_id": stage_id,
                                "target_location_id": target_loc,
                            }),
                        )
                        .await;
                    if !on_enter_spawns.is_empty() {
                        let _ = self
                            .game_stream_adapter
                            .dispatch_directives(&on_enter_spawns, game_time_hours)
                            .await;
                    }
                }
                domain::QuestTransitionEvent::StageAdvanced {
                    quest_id,
                    title,
                    from_stage_id,
                    to_stage_id,
                    to_stage_summary,
                    on_enter_spawns,
                } => {
                    let _ = self
                        .session_audit
                        .append(NewAuditRecord {
                            game_time_hours,
                            commit_id: head_commit.clone(),
                            correlation_id: Some(quest_id.clone()),
                            stream_kind: AuditStreamKind::QuestLifecycle,
                            source: "quest_lifecycle".into(),
                            summary: format!("Quest stage advanced: {title} ({from_stage_id} -> {to_stage_id})"),
                            raw_json: tr_raw,
                        })
                        .await;
                    self.debug_cb
                        .emit(
                            "quest:stage_advanced",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "from_stage_id": from_stage_id,
                                "to_stage_id": to_stage_id,
                                "to_stage_summary": to_stage_summary,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    self.record_journal(
                        None,
                        "quest_stage_advanced",
                        format!("[QUEST STAGE] {title}: {to_stage_summary}"),
                        serde_json::json!({
                            "quest_id": quest_id,
                            "from_stage_id": from_stage_id,
                            "to_stage_id": to_stage_id,
                        }),
                    );
                    self.push_overlay_event(
                        "quest",
                        &title,
                        format!("{title}: {to_stage_summary}"),
                        format!("{from_stage_id} -> {to_stage_id}"),
                        game_time_hours,
                    )
                    .await;
                    let _ = self
                        .push_game_command(GameCommand::ShowNotification {
                            text: format!("[QUEST] {title}: {to_stage_summary}"),
                        })
                        .await;
                    let (slot_idx, stage_num) = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| {
                            e.get_quest(&quest_id).map(|q| {
                                let idx = match q.status {
                                    domain::QuestLifecycleStatus::Active { stage_index } => {
                                        ((stage_index + 1) * 10) as u16
                                    }
                                    _ => 20,
                                };
                                (q.native_slot.unwrap_or(0), idx)
                            })
                        })
                        .unwrap_or((0, 20));
                    let _ = self
                        .push_game_command(GameCommand::AdvanceNativeQuestSlot {
                            request_id: format!(
                                "req_qadv_{}",
                                &uuid::Uuid::new_v4().simple().to_string()[..8]
                            ),
                            quest_id: quest_id.clone(),
                            slot_index: slot_idx,
                            stage_index: stage_num,
                            objective_text: to_stage_summary.clone(),
                        })
                        .await;
                    if !on_enter_spawns.is_empty() {
                        let _ = self
                            .game_stream_adapter
                            .dispatch_directives(&on_enter_spawns, game_time_hours)
                            .await;
                    }
                }
                domain::QuestTransitionEvent::StageBranched {
                    quest_id,
                    title,
                    from_stage_id,
                    to_stage_id,
                    choice_label,
                    to_stage_summary,
                    on_enter_spawns,
                } => {
                    let _ = self
                        .session_audit
                        .append(NewAuditRecord {
                            game_time_hours,
                            commit_id: head_commit.clone(),
                            correlation_id: Some(quest_id.clone()),
                            stream_kind: AuditStreamKind::QuestLifecycle,
                            source: "quest_lifecycle".into(),
                            summary: format!(
                                "Quest branched: {title} ({from_stage_id} -> {to_stage_id} via '{choice_label}')"
                            ),
                            raw_json: tr_raw,
                        })
                        .await;
                    self.debug_cb
                        .emit(
                            "quest_dag:stage_branched",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "from_stage_id": from_stage_id,
                                "to_stage_id": to_stage_id,
                                "choice_label": choice_label,
                                "to_stage_summary": to_stage_summary,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    let (slot_idx, stage_num) = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| {
                            e.get_quest(&quest_id).map(|q| {
                                let idx = match q.status {
                                    domain::QuestLifecycleStatus::Active { stage_index } => {
                                        ((stage_index + 1) * 10) as u16
                                    }
                                    _ => 30,
                                };
                                (q.native_slot.unwrap_or(0), idx)
                            })
                        })
                        .unwrap_or((0, 30));
                    let _ = self
                        .push_game_command(GameCommand::AdvanceNativeQuestSlot {
                            request_id: format!(
                                "req_qbr_{}",
                                &uuid::Uuid::new_v4().simple().to_string()[..8]
                            ),
                            quest_id: quest_id.clone(),
                            slot_index: slot_idx,
                            stage_index: stage_num,
                            objective_text: to_stage_summary.clone(),
                        })
                        .await;
                    if !on_enter_spawns.is_empty() {
                        let _ = self
                            .game_stream_adapter
                            .dispatch_directives(&on_enter_spawns, game_time_hours)
                            .await;
                    }
                }
                domain::QuestTransitionEvent::Completed {
                    quest_id,
                    title,
                    outcome,
                } => {
                    let _ = self
                        .session_audit
                        .append(NewAuditRecord {
                            game_time_hours,
                            commit_id: head_commit.clone(),
                            correlation_id: Some(quest_id.clone()),
                            stream_kind: AuditStreamKind::QuestLifecycle,
                            source: "quest_lifecycle".into(),
                            summary: format!("Quest completed: {title}"),
                            raw_json: tr_raw,
                        })
                        .await;
                    let loc = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| e.get_quest(&quest_id).map(|q| q.blueprint.location_id.clone()))
                        .unwrap_or_else(|| "whiterun".into());
                    if let Ok(head) = self.ensure_head(game_time_hours).await {
                        let local_alias = self
                            .orchestrator
                            .acquaintance_store()
                            .known_alias_for_location(&loc);
                        let is_ru = self
                            .orchestrator
                            .language_tracker()
                            .effective()
                            .effective_code
                            .eq_ignore_ascii_case("ru");
                        let stamped_summary = domain::stamp_local_alias_in_summary(
                            &format!("Completed AI Quest '{title}': {}", outcome.aftermath_summary),
                            local_alias.as_deref(),
                            is_ru,
                        );
                        let ev = WorldEvent {
                            id: format!("ev_quest_complete_{quest_id}"),
                            event_kind: "ai_quest_completed".into(),
                            actor_id: "player".into(),
                            location_id: loc.clone(),
                            game_time: game_time_hours,
                            summary: stamped_summary,
                            significance: 0.85,
                            perception_radius_meters: 60.0,
                            perception_channel: PerceptionChannel::Sight,
                            propagation_radius: PropagationRadius::MaxHops(2),
                            reputation_delta: outcome.reputation_delta,
                            witnesses: vec![],
                            involved_factions: vec![],
                        };
                        let _ = self.orchestrator.record_world_event(&head, ev).await;
                    }
                    self.record_player_quest_history(format!(
                        "[COMPLETED AI QUEST] '{title}' ({quest_id}): {}",
                        outcome.aftermath_summary
                    ));
                    self.debug_cb
                        .emit(
                            "quest:completed",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "reward_currency": outcome.reward_currency,
                                "reputation_delta": outcome.reputation_delta,
                                "aftermath_summary": outcome.aftermath_summary,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    self.record_journal(
                        None,
                        "quest_completed",
                        format!("[QUEST COMPLETE] {title}: {}", outcome.aftermath_summary),
                        serde_json::to_value(&outcome).unwrap_or_default(),
                    );
                    self.push_overlay_event(
                        "quest",
                        &title,
                        format!("Quest Completed: {title}"),
                        outcome.aftermath_summary.clone(),
                        game_time_hours,
                    )
                    .await;
                    let _ = self
                        .push_game_command(GameCommand::ShowNotification {
                            text: format!("[QUEST COMPLETE] {title}"),
                        })
                        .await;
                    // M24-4 (#460, #462): Complete native quest slot & materialize non-monetary rewards.
                    let slot_idx = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| e.native_slot_for(&quest_id))
                        .unwrap_or(0);
                    let _ = self
                        .push_game_command(GameCommand::CompleteNativeQuestSlot {
                            request_id: format!(
                                "req_qcomp_{}",
                                &uuid::Uuid::new_v4().simple().to_string()[..8]
                            ),
                            quest_id: quest_id.clone(),
                            slot_index: slot_idx,
                            summary: outcome.aftermath_summary.clone(),
                        })
                        .await;
                    if !outcome.reward_directives.is_empty() {
                        let _ = self
                            .game_stream_adapter
                            .dispatch_directives(&outcome.reward_directives, game_time_hours)
                            .await;
                    }
                }
                domain::QuestTransitionEvent::Failed {
                    quest_id,
                    title,
                    reason,
                    outcome,
                } => {
                    let _ = self
                        .session_audit
                        .append(NewAuditRecord {
                            game_time_hours,
                            commit_id: head_commit.clone(),
                            correlation_id: Some(quest_id.clone()),
                            stream_kind: AuditStreamKind::QuestLifecycle,
                            source: "quest_lifecycle".into(),
                            summary: format!("Quest failed: {title} ({reason})"),
                            raw_json: tr_raw,
                        })
                        .await;
                    let loc = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| e.get_quest(&quest_id).map(|q| q.blueprint.location_id.clone()))
                        .unwrap_or_else(|| "whiterun".into());
                    if let Ok(head) = self.ensure_head(game_time_hours).await {
                        let ev = WorldEvent {
                            id: format!("ev_quest_failed_{quest_id}"),
                            event_kind: "ai_quest_failed".into(),
                            actor_id: "player".into(),
                            location_id: loc.clone(),
                            game_time: game_time_hours,
                            summary: format!("Failed AI Quest '{title}' ({reason}): {}", outcome.aftermath_summary),
                            significance: 0.75,
                            perception_radius_meters: 50.0,
                            perception_channel: PerceptionChannel::Sight,
                            propagation_radius: PropagationRadius::MaxHops(1),
                            reputation_delta: outcome.reputation_delta,
                            witnesses: vec![],
                            involved_factions: vec![],
                        };
                        let _ = self.orchestrator.record_world_event(&head, ev).await;
                    }
                    self.record_player_quest_history(format!(
                        "[FAILED AI QUEST] '{title}' ({quest_id}): {reason}"
                    ));
                    self.debug_cb
                        .emit(
                            "quest:failed",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "reason": reason,
                                "reputation_delta": outcome.reputation_delta,
                                "aftermath_summary": outcome.aftermath_summary,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    let slot_idx = self
                        .quest_lifecycle
                        .lock()
                        .ok()
                        .and_then(|e| e.native_slot_for(&quest_id))
                        .unwrap_or(0);
                    let _ = self
                        .push_game_command(GameCommand::FailNativeQuestSlot {
                            request_id: format!(
                                "req_qfail_{}",
                                &uuid::Uuid::new_v4().simple().to_string()[..8]
                            ),
                            quest_id: quest_id.clone(),
                            slot_index: slot_idx,
                            reason: reason.clone(),
                        })
                        .await;
                    self.record_journal(
                        None,
                        "quest_failed",
                        format!("[QUEST FAILED] {title}: {reason}"),
                        serde_json::json!({
                            "quest_id": quest_id,
                            "reason": reason,
                            "outcome": outcome,
                        }),
                    );
                    self.push_overlay_event(
                        "quest",
                        &title,
                        format!("Quest Failed: {title} ({reason})"),
                        outcome.aftermath_summary.clone(),
                        game_time_hours,
                    )
                    .await;
                    let _ = self
                        .push_game_command(GameCommand::ShowNotification {
                            text: format!("[QUEST FAILED] {title}: {reason}"),
                        })
                        .await;
                }
                domain::QuestTransitionEvent::Authored { .. } => {}
            }
        }
    }

    /// M17-2: Executes an arbitrary composite scenario through the decoupled `ConsequenceDirector`
    /// (with location-aware deferred materialization via `PendingScenarioQueue`).
    pub async fn execute_director_scenario(
        &self,
        req: consequence_engine::ScenarioDirectiveRequest,
    ) -> DomainResult<(consequence_engine::ConsequencePlan, usize)> {
        let gt = self.current_game_time();
        let _ = self.ensure_head(gt).await?;
        self.consequence_director
            .execute_scenario(&req, gt)
            .await
            .map_err(|e| domain::DomainError::InvalidWorldPack(e.to_string()))
    }

    /// M16-2: Returns current `ConsequenceDirector` status (policy, LLM/template counts, cooldown).
    pub fn director_status(&self) -> consequence_engine::DirectorStatus {
        self.consequence_director.status()
    }

    /// M16-2: Updates `ConsequenceDirector` policy at runtime (Dashboard / Android Companion).
    pub fn update_director_policy(&self, policy: consequence_engine::ConsequencePolicy) {
        self.consequence_director.update_policy(policy);
    }

    /// M16-2: Returns recent `ConsequencePlan`s (newest first) from the decoupled `consequence-engine`.
    pub fn recent_consequences(&self) -> Vec<consequence_engine::ConsequencePlan> {
        self.consequence_director.recent_plans()
    }

    /// M16-2 (upgrades M15-2): Triggers a cascading `ConsequencePlan` through the decoupled
    /// `consequence_engine::ConsequenceDirector` (with Skyrim KG + GameStream + LLM + Telemetry adapters).
    pub async fn trigger_world_consequence(
        &self,
        template_id: Option<&str>,
        target_actor_override: Option<&str>,
    ) -> DomainResult<consequence_engine::ConsequencePlan> {
        let gt = self.current_game_time();
        let _ = self.ensure_head(gt).await?;

        let npc = self.world_pack.npcs.iter().find(|n| !n.is_dead);
        let loc_id = npc
            .map(|n| n.current_location.clone())
            .or_else(|| self.world_pack.locations.first().map(|l| l.id.clone()))
            .unwrap_or_else(|| "riverwood".into());
        let loc_name = self
            .world_pack
            .locations
            .iter()
            .find(|l| l.id == loc_id)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| loc_id.clone());

        let signal = consequence_engine::InboundWorldSignal {
            signal_id: format!("sig_manual_{}", &Uuid::new_v4().simple().to_string()[..8]),
            game_id: self.world_pack.game_id.clone(),
            event_kind: template_id.unwrap_or("legendary_forging").to_string(),
            category: "craft".into(),
            location_id: loc_id,
            location_name: loc_name,
            summary: format!(
                "Notable event involving {} triggered consequence evaluation",
                npc.map(|n| n.name.as_str()).unwrap_or("a local artisan")
            ),
            primary_actor_id: npc.map(|n| n.id.clone()),
            primary_actor_name: npc.map(|n| n.name.clone()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 1.0,
            game_time_hours: gt,
            metadata: std::collections::HashMap::new(),
        };

        let outcome = self
            .consequence_director
            .evaluate_signal(&signal, template_id, target_actor_override, true)
            .await
            .map_err(|e| domain::DomainError::InvalidWorldPack(e.to_string()))?;

        match outcome {
            consequence_engine::EvaluationOutcome::Triggered { plan, .. } => Ok(*plan),
            consequence_engine::EvaluationOutcome::Skipped { reason } => {
                Err(domain::DomainError::InvalidWorldPack(format!(
                    "director skipped forced consequence: {reason}"
                )))
            }
        }
    }

    /// Selects the nearest living NPCs within the configured proximity economy circle (M11-2).
    pub fn select_economy_circle(&self) -> Vec<EconomyCircleNpc> {
        let (max_npcs, radius_m) = {
            let st = self.ai_life.lock().unwrap();
            (
                st.config.economy_circle_max_npcs.max(1),
                st.config.economy_circle_radius_m.max(1.0),
            )
        };
        self.orchestrator
            .live_perception()
            .list_fresh()
            .into_iter()
            .filter(|obs| obs.distance_to_player_meters <= radius_m)
            .take(max_npcs)
            .map(|obs| EconomyCircleNpc {
                npc_id: obs.npc_id,
                npc_name: obs.npc_name,
                location_id: obs.location_id,
                distance_meters: obs.distance_to_player_meters,
            })
            .collect()
    }

    pub fn ai_life_status(&self) -> AiLifeLoopStatus {
        let circle = self.select_economy_circle();
        let st = self.ai_life.lock().unwrap();
        AiLifeLoopStatus {
            armed: st.armed,
            active_save_name: st.active_save_name.clone(),
            config: st.config.clone(),
            ticks_completed: st.ticks_completed,
            economy_circle_npcs: circle,
            last_banter_pair: st.last_banter_pair.clone(),
            last_worldview_npc: st.last_worldview_npc.clone(),
            llm_calls_in_window: st.llm_calls_in_window,
        }
    }

    pub fn update_ai_life_config(&self, cfg: AiLifeLoopConfig) -> AiLifeLoopStatus {
        {
            let mut st = self.ai_life.lock().unwrap();
            st.config = cfg;
        }
        self.ai_life_status()
    }

    async fn arm_life_loop(&self, save_name: &str, commit_id: &str) {
        let cfg = {
            let mut st = self.ai_life.lock().unwrap();
            st.armed = true;
            st.active_save_name = Some(save_name.to_string());
            st.last_banter_ms = 0;
            st.last_worldview_ms = 0;
            st.config.clone()
        };
        self.debug_cb
            .emit(
                "life_loop:armed_on_save_load",
                serde_json::json!({
                    "save_name": save_name,
                    "commit_id": commit_id,
                    "enabled": cfg.enabled,
                    "economy_circle_max_npcs": cfg.economy_circle_max_npcs,
                    "economy_circle_radius_m": cfg.economy_circle_radius_m,
                }),
            )
            .await;
        self.record_journal(
            Some(commit_id.to_string()),
            "life_loop_armed",
            format!(
                "AI Life Loop armed on save '{save_name}' (economy circle: max {} NPCs within {:.0}m)",
                cfg.economy_circle_max_npcs, cfg.economy_circle_radius_m
            ),
            serde_json::json!({
                "save_name": save_name,
                "economy_circle_max_npcs": cfg.economy_circle_max_npcs,
                "economy_circle_radius_m": cfg.economy_circle_radius_m,
            }),
        );
        self.push_overlay_event(
            "life",
            "AI Life Loop",
            format!(
                "Armed on '{}' (tracking up to {} NPCs within {:.0}m)",
                save_name, cfg.economy_circle_max_npcs, cfg.economy_circle_radius_m
            ),
            format!("commit {}", &commit_id[..commit_id.len().min(8)]),
            self.current_game_time(),
        )
        .await;
    }

    fn disarm_life_loop(&self, reason: &str) {
        if let Ok(mut st) = self.ai_life.lock() {
            st.armed = false;
            st.active_save_name = None;
        }
        self.record_journal(
            None,
            "life_loop_disarmed",
            format!("AI Life Loop disarmed ({reason})"),
            serde_json::json!({ "reason": reason }),
        );
    }

    /// Deterministically disambiguates generic/duplicate NPC display names (e.g. `"Whiterun Guard"`)
    /// by appending the last 4 uppercase hex digits of `npc_id` (e.g. `"Whiterun Guard #707B"`),
    /// while leaving unique named NPCs (`"Amren"`, `"Lucia"`, etc.) untouched (journal#258, M12B-1).
    pub fn disambiguate_npc_display_name(
        raw_name: &str,
        npc_id: &str,
        duplicate_name_in_batch: bool,
    ) -> String {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed.contains('#') {
            return trimmed.to_string();
        }
        const GENERIC_TOKENS: &[&str] = &[
            "guard",
            "soldier",
            "bandit",
            "mercenary",
            "hunter",
            "vigilant",
            "courier",
            "noble",
            "citizen",
            "farmer",
            "forsworn",
            "thalmor",
            "stormcloak",
            "imperial",
            "necromancer",
            "conjurer",
            "mage",
            "vampire",
            "dawnguard",
        ];
        let is_generic = trimmed
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| {
                let lower = word.to_ascii_lowercase();
                GENERIC_TOKENS.iter().any(|&tok| tok == lower)
            });
        if !duplicate_name_in_batch && !is_generic {
            return trimmed.to_string();
        }
        let clean_id = npc_id
            .trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X");
        let suffix: String = if clean_id.len() >= 4 {
            clean_id[clean_id.len() - 4..].to_ascii_uppercase()
        } else if !clean_id.is_empty() {
            clean_id.to_ascii_uppercase()
        } else {
            "NPC".to_string()
        };
        format!("{trimmed} #{suffix}")
    }

    /// Normalizes hex FormIDs (e.g. "0x0001347c" -> "0x0001347C") for canonical matching (M26-1).
    fn normalize_form_id(id: &str) -> String {
        let trimmed = id.trim();
        if let Some(rest) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
            format!("0x{}", rest.to_ascii_uppercase())
        } else {
            trimmed.to_string()
        }
    }

    /// Returns true if an NPC display name is a generic Skyrim template name that MUST NOT be
    /// aliased by name to a unique seeded NPC (M26-1, journal#526).
    fn is_generic_npc_name(raw_name: &str) -> bool {
        let clean = raw_name
            .split(" #")
            .next()
            .unwrap_or(raw_name)
            .trim()
            .to_ascii_lowercase();
        if clean.is_empty() {
            return true;
        }
        const GENERIC_EXACT: &[&str] = &[
            "guard", "bandit", "courier", "soldier", "citizen", "villager", "hunter",
            "mercenary", "forsworn", "vampire", "necromancer", "mage", "beggar",
            "farmer", "miner", "priest", "bard", "merchant", "traveler", "prisoner",
            "draugr", "skeleton", "assassin", "thief", "cultist", "conjurer",
            "marauder", "outlaw", "highwayman", "plunderer", "watchman", "noble",
            "peasant", "servant", "laborer", "worker", "woodcutter", "alchemist",
            "blacksmith", "innkeeper", "horse", "dog", "wolf", "bear", "troll",
            "dragon", "skeever", "mudcrab", "giant", "falmer", "spriggan",
        ];
        if GENERIC_EXACT.contains(&clean.as_str()) {
            return true;
        }
        const GENERIC_SUBSTRINGS: &[&str] = &[
            "guard", "bandit", "soldier", "thalmor", "courier", "stormcloak",
            "imperial", "forsworn", "vampire", "necromancer", "dynamic ", "distant npc",
        ];
        GENERIC_SUBSTRINGS.iter().any(|sub| clean.contains(sub))
    }

    /// Resolves an incoming live Actor RefID to its canonical `world_pack.json` BaseID (M26-1, journal#526).
    ///
    /// Order:
    /// 1. Already a canonical `world_pack` ID -> return as-is.
    /// 2. Cached `RefID -> BaseID` alias -> return cached BaseID.
    /// 3. Explicit `base_form_id` matching a `world_pack` NPC -> bind bidirectional alias + emit `npc:canonical_id_resolved`.
    /// 4. Exact unique non-generic `npc_name` match in `world_pack` -> bind bidirectional alias + emit `npc:canonical_id_resolved`.
    /// 5. Unseeded dynamic/generic actor -> keep incoming `RefID`.
    pub async fn resolve_canonical_npc_id(
        &self,
        incoming_ref_id: &str,
        base_form_id: Option<&str>,
        npc_name: Option<&str>,
    ) -> String {
        let ref_key = Self::normalize_form_id(incoming_ref_id);
        if let Some(wp_npc) = self
            .world_pack
            .npcs
            .iter()
            .find(|n| n.id.eq_ignore_ascii_case(&ref_key))
        {
            return wp_npc.id.clone();
        }
        if let Ok(map) = self.npc_ref_to_canonical.lock()
            && let Some(cached) = map.get(&ref_key)
        {
            return cached.clone();
        }

        let mut resolved: Option<(&domain::NpcProfile, &'static str)> = None;
        if let Some(bfid) = base_form_id {
            let bfid_key = Self::normalize_form_id(bfid);
            if let Some(wp_npc) = self
                .world_pack
                .npcs
                .iter()
                .find(|n| n.id.eq_ignore_ascii_case(&bfid_key))
            {
                resolved = Some((wp_npc, "base_form_id"));
            }
        }
        if resolved.is_none()
            && let Some(raw_name) = npc_name
        {
            let clean_name = raw_name.split(" #").next().unwrap_or(raw_name).trim();
            if !Self::is_generic_npc_name(clean_name) {
                let matches: Vec<&domain::NpcProfile> = self
                    .world_pack
                    .npcs
                    .iter()
                    .filter(|n| n.name.eq_ignore_ascii_case(clean_name))
                    .collect();
                if matches.len() == 1 {
                    resolved = Some((matches[0], "unique_name_fallback"));
                }
            }
        }

        if let Some((wp_npc, method)) = resolved {
            let canonical_id = wp_npc.id.clone();
            if let Ok(mut map) = self.npc_ref_to_canonical.lock() {
                map.insert(ref_key.clone(), canonical_id.clone());
            }
            if let Ok(mut rev) = self.npc_canonical_to_ref.lock() {
                rev.insert(canonical_id.clone(), ref_key.clone());
            }
            self.debug_cb
                .emit(
                    "npc:canonical_id_resolved",
                    serde_json::json!({
                        "ref_id": ref_key,
                        "base_form_id": base_form_id,
                        "canonical_id": canonical_id,
                        "npc_name": wp_npc.name,
                        "resolution_method": method,
                        "has_backstory": !wp_npc.backstory.is_empty(),
                        "motivations_count": wp_npc.motivations.len(),
                        "social_links_count": wp_npc.social_links.len(),
                    }),
                )
                .await;
            return canonical_id;
        }

        incoming_ref_id.to_string()
    }

    /// Synchronous lookup of an already-bound live RefID -> canonical BaseID alias (M26-1).
    pub fn resolve_cached_canonical_id(&self, ref_or_canonical_id: &str) -> String {
        let key = Self::normalize_form_id(ref_or_canonical_id);
        if let Ok(map) = self.npc_ref_to_canonical.lock()
            && let Some(canonical) = map.get(&key)
        {
            return canonical.clone();
        }
        ref_or_canonical_id.to_string()
    }

    /// Translates a canonical BaseID back to the live Actor RefID for outbound SKSE commands (M26-1).
    pub fn resolve_outbound_ref_id(&self, canonical_or_ref_id: &str) -> String {
        let key = Self::normalize_form_id(canonical_or_ref_id);
        if let Ok(rev) = self.npc_canonical_to_ref.lock()
            && let Some(live_ref) = rev.get(&key)
        {
            return live_ref.clone();
        }
        canonical_or_ref_id.to_string()
    }

    /// Allows nearby NPCs to initiate autonomous banter both when they have concrete local
    /// rumors/events AND when they are idle in the same settlement (discussing weather, work,
    /// daily life, or global Skyrim politics like the Thalmor/Empire/Civil War).
    async fn pair_has_banter_hook(
        &self,
        _head: &domain::CommitId,
        _npc_a_id: &str,
        _npc_b_id: &str,
        _game_time: f64,
    ) -> bool {
        true
    }

    /// Auto-registers any newly observed living NPC from `PerceptionSnapshot` into the KG
    /// so every nearby Skyrim actor has an entry in the graph alongside `world_pack.json` (M11-2).
    async fn auto_register_observed_npcs(
        &self,
        observations: &[domain::NpcLiveAwareness],
        fallback_location: &str,
        game_time: f64,
    ) {
        let Ok(head) = self.ensure_head(game_time).await else {
            return;
        };
        let default_loc = if self
            .world_pack
            .locations
            .iter()
            .any(|l| l.id == fallback_location)
        {
            fallback_location.to_string()
        } else {
            self.world_pack
                .locations
                .first()
                .map(|l| l.id.clone())
                .unwrap_or_else(|| "whiterun".into())
        };
        let mut deltas = Vec::new();
        let mut added_names = Vec::new();
        for obs in observations {
            if self.kg.get_npc(&head, &obs.npc_id).await.ok().flatten().is_some() {
                continue;
            }
            let loc = if self
                .world_pack
                .locations
                .iter()
                .any(|l| l.id == obs.location_id)
            {
                obs.location_id.clone()
            } else {
                default_loc.clone()
            };
            let live_vt = obs
                .voice_type
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            let inferred_gender = match live_vt.as_deref() {
                Some(vt) if vt.contains("female") => "Female".to_string(),
                Some(vt) if vt.contains("male") => "Male".to_string(),
                _ => "Unknown".to_string(),
            };
            let inferred_voice_profile = live_vt.map(|vt| domain::VoiceProfile {
                voice_id: vt,
                race: "Nord".into(),
                gender: inferred_gender.clone(),
                pitch: 1.0,
                clone_reference_path: None,
            });
            let npc = NpcProfile {
                id: obs.npc_id.clone(),
                name: obs.npc_name.clone(),
                race: "Nord".into(),
                gender: inferred_gender,
                current_location: loc.clone(),
                factions: vec![],
                traits: vec!["citizen".into()],
                base_lore: format!("{} encountered in {}.", obs.npc_name, loc),
                player_relationship: 0.0,
                capabilities: vec![
                    "give_item".into(),
                    "look_at".into(),
                    "perceive_surroundings".into(),
                    "get_relationship".into(),
                    "adjust_relationship".into(),
                    "think_aloud".into(),
                ],
                voice_profile: inferred_voice_profile,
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
            added_names.push(format!("{} ({})", obs.npc_name, obs.npc_id));
            deltas.push(GraphDelta::UpsertNpc(npc));
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: obs.npc_id.clone(),
                scope: AclScope::Location(loc),
                known_since_game_time: game_time,
                certainty: 1.0,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
            }));
        }
        if !deltas.is_empty()
            && let Ok(next) = self
                .kg
                .append_commit(
                    &head,
                    game_time,
                    format!("Auto-registered {} nearby NPC(s)", added_names.len()),
                    None,
                    deltas,
                )
                .await
        {
            self.record_journal(
                Some(next),
                "npc_auto_registered",
                format!("Auto-registered nearby NPCs in KG: {}", added_names.join(", ")),
                serde_json::json!({ "npcs": added_names }),
            );
        }
    }

    /// Runs one Save-Load-Gated, Proximity-Scoped AI Life Loop tick (M11-2, journal#238).
    /// Strictly no-op (`ran: false`, 0 LLM calls) when `armed == false` (Main Menu) or player is dead.
    pub async fn run_ai_life_tick(
        &self,
        force_ignore_cooldowns: bool,
    ) -> DomainResult<AiLifeTickOutcome> {
        let now_ms = domain::LivePerceptionStore::now_wall_ms();
        let (armed, cfg, can_worldview, can_banter, budget_ok) = {
            let mut st = self.ai_life.lock().unwrap();
            if now_ms.saturating_sub(st.llm_window_start_ms) >= 60_000 {
                st.llm_window_start_ms = now_ms;
                st.llm_calls_in_window = 0;
            }
            let can_wv = force_ignore_cooldowns
                || st.last_worldview_ms == 0
                || now_ms.saturating_sub(st.last_worldview_ms)
                    >= st.config.worldview_cooldown_secs.saturating_mul(1000);
            let can_bn = if st.config.banter_cooldown_secs == 0 {
                force_ignore_cooldowns
            } else {
                force_ignore_cooldowns
                    || st.last_banter_ms == 0
                    || now_ms.saturating_sub(st.last_banter_ms)
                        >= st.config.banter_cooldown_secs.saturating_mul(1000)
            };
            let budget = st.llm_calls_in_window < st.config.max_llm_calls_per_minute;
            (st.armed, st.config.clone(), can_wv, can_bn, budget)
        };

        if !force_ignore_cooldowns && self.is_player_in_active_dialogue() {
            return Ok(AiLifeTickOutcome {
                ran: false,
                reason: "paused_for_active_player_dialogue".into(),
                economy_circle_npcs: Vec::new(),
                worldview_npc: None,
                worldview_opinions_count: 0,
                banter_pair: None,
                banter_lines_count: 0,
                commands_pushed: 0,
                offline_events_generated: Vec::new(),
                new_rumor_grants: 0,
            });
        }

        if !armed || !cfg.enabled {
            return Ok(AiLifeTickOutcome {
                ran: false,
                reason: if !armed {
                    "disarmed_until_save_load".into()
                } else {
                    "disabled_by_config".into()
                },
                economy_circle_npcs: Vec::new(),
                worldview_npc: None,
                worldview_opinions_count: 0,
                banter_pair: None,
                banter_lines_count: 0,
                commands_pushed: 0,
                offline_events_generated: Vec::new(),
                new_rumor_grants: 0,
            });
        }

        let gt = self.current_game_time();
        let head = self.ensure_head(gt).await?;
        if self.kg.is_player_dead(&head).await.unwrap_or(false) {
            self.disarm_life_loop("player_dead");
            return Ok(AiLifeTickOutcome {
                ran: false,
                reason: "player_dead".into(),
                economy_circle_npcs: Vec::new(),
                worldview_npc: None,
                worldview_opinions_count: 0,
                banter_pair: None,
                banter_lines_count: 0,
                commands_pushed: 0,
                offline_events_generated: Vec::new(),
                new_rumor_grants: 0,
            });
        }

        let circle = self.select_economy_circle();
        let _player_loc = circle
            .first()
            .map(|c| c.location_id.clone())
            .unwrap_or_else(|| "whiterun".into());

        // 1. M15-1 (fixes journal#312): Evaluate rumor propagation strictly at real Skyrim
        // calendar time (`gt = self.current_game_time()`), NEVER artificially fast-forwarding
        // `current_game_time` by +2.0h. Artificial time-skipping stays exclusively in
        // `POST /api/sim/world-loop/step`.
        let sim_gt = gt;
        let mut head = head;
        let mut new_rumor_grants = 0usize;
        if let Ok(ticks) = self.run_daily_rumor_cron_if_needed(sim_gt).await {
            new_rumor_grants = ticks.iter().map(|t| t.new_grants_count).sum();
            if let Ok(Some(h)) = self.kg.head().await {
                head = h;
            }
        }
        let offline_events_generated: Vec<String> = Vec::new();

        let mut worldview_npc: Option<String> = None;
        let mut worldview_opinions_count = 0usize;
        let mut banter_pair: Option<(String, String)> = None;
        let mut banter_lines_count = 0usize;
        let mut commands_pushed = 0usize;
        let mut llm_used_this_tick = 0u32;

        // 2. Per-NPC Worldview Synthesis & Ambient Self-Talk strictly within Economy Circle.
        if can_worldview && budget_ok {
            let wv_cfg = domain::WorldviewSynthesisConfig::default();
            for member in &circle {
                if let Ok(wv) = self
                    .orchestrator
                    .synthesize_worldview_for_npc(&head, &member.npc_id, sim_gt, &wv_cfg)
                    .await
                    && (!wv.opinions.is_empty() || !wv.commands.is_empty())
                {
                    head = wv.new_commit_id;
                    worldview_npc = Some(member.npc_id.clone());
                    worldview_opinions_count = wv.opinions.len();
                    llm_used_this_tick += 1;
                    for op in &wv.opinions {
                        self.push_overlay_event(
                            "worldview",
                            &member.npc_name,
                            format!(
                                "Concluded [{}] from {}: {}",
                                op.sentiment, op.event_id, op.stance_summary
                            ),
                            op.spoken_thought.clone().unwrap_or_default(),
                            sim_gt,
                        )
                        .await;
                        if let Some(ref notice) = op.hud_memory_notice {
                            // M26-2 (fixes journal#514): Passive WorldviewSynthesizer reactions to
                            // background WorldSim/Consequence events MUST emit hud_routed: false
                            // so they never spam the player's HUD with spurious reputation drops.
                            let player_caused = Self::is_player_caused_event_id(&op.event_id);
                            self.push_overlay_event_with_hud(
                                "memory",
                                &member.npc_name,
                                notice.clone(),
                                format!("worldview: {}", op.event_id),
                                sim_gt,
                                Some(player_caused),
                            )
                            .await;
                        }
                    }
                    for cmd in wv.commands {
                        if let GameCommand::NpcSpeakAmbient {
                            ref npc_id,
                            ref npc_name,
                            ref text,
                            ..
                        } = cmd
                        {
                            // M36-2 (journal#670, #675): GameCommand::NpcSpeakAmbient already
                            // renders `NPC (mutters): ...` in Skyrim HUD; do NOT also send a
                            // duplicate `[AMBIENT]` HUD notification via push_overlay_event.
                            self.record_journal(
                                None,
                                "ambient_monologue",
                                format!("{} mutters: \"{}\"", npc_name, text),
                                serde_json::json!({
                                    "npc_id": npc_id,
                                    "npc_name": npc_name,
                                    "text": text,
                                    "game_time_hours": sim_gt,
                                }),
                            );
                            self.debug_cb
                                .emit(
                                    "hud:ambient_deduplicated",
                                    serde_json::json!({
                                        "npc_id": npc_id,
                                        "npc_name": npc_name,
                                    }),
                                )
                                .await;
                        }
                        let _ = self.push_game_command(cmd).await;
                        commands_pushed += 1;
                    }
                    break;
                }
            }
        }

        // 3. Radiant NPC-to-NPC Banter between the 2 nearest compatible Economy Circle NPCs.
        // Live playtest fix: require same interior/exterior zone, <= 25m from player, and when a
        // live game client is connected, physically walk npc_a to within <= 3.0m of npc_b via
        // `ApproachActor` (parallelized with LLM+TTS pre-render) before unlocking speech.
        let (still_under_budget, prev_banter_pair) = {
            let st = self.ai_life.lock().unwrap();
            (
                st.llm_calls_in_window + llm_used_this_tick < st.config.max_llm_calls_per_minute,
                st.last_banter_pair.clone(),
            )
        };
        if can_banter
            && still_under_budget
            && circle.len() >= 2
            && !self.is_player_in_active_dialogue()
            && !self.has_running_action_pipeline()
        {
            // Collect all compatible pairs within 25m in the same interior/exterior zone,
            // preferring a fresh pair different from `last_banter_pair` so townsfolk rotate naturally.
            let mut compatible_pairs: Vec<(&EconomyCircleNpc, &EconomyCircleNpc)> = Vec::new();
            for (i, a) in circle.iter().enumerate() {
                if a.distance_meters > 25.0 {
                    continue;
                }
                let a_int = self
                    .orchestrator
                    .live_perception()
                    .get_fresh(&a.npc_id)
                    .map(|o| o.is_interior);
                for b in &circle[i + 1..] {
                    let b_int = self
                        .orchestrator
                        .live_perception()
                        .get_fresh(&b.npc_id)
                        .map(|o| o.is_interior);
                    if b.distance_meters <= 25.0
                        && a.location_id == b.location_id
                        && a_int == b_int
                    {
                        compatible_pairs.push((a, b));
                    }
                }
            }
            let pair = compatible_pairs
                .iter()
                .copied()
                .find(|(a, b)| {
                    prev_banter_pair.as_ref().is_none_or(|(pa, pb)| {
                        !((pa == &a.npc_id && pb == &b.npc_id)
                            || (pa == &b.npc_id && pb == &a.npc_id))
                    })
                })
                .or_else(|| compatible_pairs.first().copied());
            if let Some((npc_a, npc_b)) = pair {
                let has_hook = self
                    .pair_has_banter_hook(&head, &npc_a.npc_id, &npc_b.npc_id, sim_gt)
                    .await;
                let witnesses: Vec<String> = circle.iter().map(|c| c.npc_id.clone()).collect();
                if has_hook
                    && !self.is_player_in_active_dialogue()
                    && !self.has_running_action_pipeline()
                {
                    let live_connected = self.connected_ws_clients() > 0;
                    let (banter_res, approach_ok) = if live_connected {
                        let approach_req_id =
                            format!("req_banter_app_{}", &Uuid::new_v4().simple().to_string()[..8]);
                        let ack_rx = self.subscribe_acks();
                        let _ = self
                            .push_game_command(GameCommand::ApproachActor {
                                request_id: approach_req_id.clone(),
                                npc_id: npc_a.npc_id.clone(),
                                target_actor_id: npc_b.npc_id.clone(),
                                walk_speed: 1.0,
                                stop_distance_m: 2.0,
                                pace: "walk".to_string(),
                            })
                            .await;
                        commands_pushed += 1;
                        let (b_res, wait_res) = tokio::join!(
                            self.orchestrator.handle_radiant_banter(
                                &head,
                                &npc_a.npc_id,
                                &npc_b.npc_id,
                                &npc_a.location_id,
                                &witnesses,
                                sim_gt,
                            ),
                            self.wait_for_approach_arrival(
                                ack_rx,
                                &approach_req_id,
                                &npc_a.npc_id,
                                &npc_b.npc_id,
                                2.0,
                                std::time::Duration::from_secs(25),
                            )
                        );
                        let ok = matches!(
                            wait_res,
                            ApproachWaitOutcome::Arrived(_)
                                | ApproachWaitOutcome::WithinSpeechRange(_)
                        );
                        if !ok {
                            tracing::info!(
                                npc_a = %npc_a.npc_name,
                                npc_b = %npc_b.npc_name,
                                outcome = ?wait_res,
                                "Radiant banter suppressed: NPCs did not reach <=2.0m proximity"
                            );
                        }
                        (b_res, ok)
                    } else {
                        (
                            self.orchestrator
                                .handle_radiant_banter(
                                    &head,
                                    &npc_a.npc_id,
                                    &npc_b.npc_id,
                                    &npc_a.location_id,
                                    &witnesses,
                                    sim_gt,
                                )
                                .await,
                            true,
                        )
                    };

                    if approach_ok
                        && !self.has_running_action_pipeline()
                        && let Ok(banter) = banter_res
                    {
                        banter_pair = Some((npc_a.npc_id.clone(), npc_b.npc_id.clone()));
                        banter_lines_count = banter.lines.len();
                        llm_used_this_tick += 2;
                        for (idx, (speaker_id, line_text)) in banter.lines.iter().enumerate() {
                            let speaker_name = if speaker_id == &npc_a.npc_id {
                                &npc_a.npc_name
                            } else if speaker_id == &npc_b.npc_id {
                                &npc_b.npc_name
                            } else {
                                speaker_id
                            };
                            let listener_name = if idx % 2 == 0 {
                                &npc_b.npc_name
                            } else {
                                &npc_a.npc_name
                            };
                            self.push_overlay_event(
                                "banter",
                                speaker_name,
                                format!("to {}: {}", listener_name, line_text),
                                format!(
                                    "{} <-> {} @ {}",
                                    npc_a.npc_name, npc_b.npc_name, npc_a.location_id
                                ),
                                sim_gt,
                            )
                            .await;
                        }
                        for cmd in banter.commands {
                            let _ = self.push_game_command(cmd).await;
                            commands_pushed += 1;
                        }
                        self.record_journal(
                            Some(banter.new_commit_id),
                            "life_loop_banter",
                            format!(
                                "Economy Circle Banter: {} <-> {} @ {} ({} lines, {} gossip shared)",
                                npc_a.npc_name,
                                npc_b.npc_name,
                                npc_a.location_id,
                                banter_lines_count,
                                banter.shared_gossip_count
                            ),
                            serde_json::json!({
                                "npc_a": npc_a.npc_id,
                                "npc_b": npc_b.npc_id,
                                "lines": banter.lines,
                                "shared_gossip_count": banter.shared_gossip_count,
                            }),
                        );
                    }
                }
            }
        }

        {
            let mut st = self.ai_life.lock().unwrap();
            st.ticks_completed += 1;
            st.llm_calls_in_window += llm_used_this_tick;
            if worldview_npc.is_some() {
                st.last_worldview_ms = now_ms;
                st.last_worldview_npc = worldview_npc.clone();
            }
            if banter_pair.is_some() {
                st.last_banter_ms = now_ms;
                st.last_banter_pair = banter_pair.clone();
            }
        }

        let outcome = AiLifeTickOutcome {
            ran: true,
            reason: "ok".into(),
            economy_circle_npcs: circle,
            worldview_npc,
            worldview_opinions_count,
            banter_pair,
            banter_lines_count,
            commands_pushed,
            offline_events_generated,
            new_rumor_grants,
        };
        self.debug_cb
            .emit(
                "life_loop:tick",
                serde_json::to_value(&outcome).unwrap_or_default(),
            )
            .await;
        Ok(outcome)
    }

    /// Spawns a detached background dispatcher for `ActionGraphPlan` pipelines so neither
    /// HTTP client timeouts (`/api/dialogue/utterance`) nor the live Skyrim WS receive loop
    /// can deadlock or abort an active multi-agent Action Graph mid-flight.
    pub fn spawn_action_pipeline_worker(self: &Arc<Self>) {
        let mut guard = match self.action_pipeline_tx.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.is_some() {
            return;
        }
        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(domain::ActionGraphPlan, String)>();
        *guard = Some(tx);
        drop(guard);

        let rt = Arc::clone(self);
        tokio::spawn(async move {
            while let Some((plan, location_id)) = rx.recv().await {
                let rt_exec = Arc::clone(&rt);
                tokio::spawn(async move {
                    let plan_id = plan.plan_id.clone();
                    let actor_id = plan.actor_id.clone();
                    if let Err(err) = rt_exec.execute_action_pipeline(plan, &location_id).await {
                        tracing::warn!(
                            plan_id = %plan_id,
                            actor_id = %actor_id,
                            error = %err,
                            "Detached ActionGraphPlan execution failed"
                        );
                    }
                });
            }
        });
    }

    /// Dispatches an `ActionGraphPlan` to the detached background worker when active (live sidecar),
    /// or runs it inline deterministically when no worker was spawned (unit tests).
    async fn dispatch_action_pipeline(
        &self,
        plan: domain::ActionGraphPlan,
        location_id: &str,
    ) {
        let plan = if let Some(tx) = self
            .action_pipeline_tx
            .lock()
            .ok()
            .and_then(|g| g.clone())
        {
            match tx.send((plan, location_id.to_string())) {
                Ok(()) => return,
                Err(e) => e.0.0,
            }
        } else {
            plan
        };
        if let Err(err) = self.execute_action_pipeline(plan, location_id).await {
            tracing::warn!(error = %err, "Inline ActionGraphPlan execution failed");
        }
    }

    /// Spawns the background Save-Load-Gated AI Life Loop task (strictly dormant until `SessionLoad`).
    pub fn spawn_ai_life_loop(self: &Arc<Self>) {
        self.spawn_action_pipeline_worker();
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let secs = rt
                    .ai_life
                    .lock()
                    .map(|st| st.config.tick_interval_secs.clamp(5, 300))
                    .unwrap_or(25);
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                let armed_and_enabled = rt
                    .ai_life
                    .lock()
                    .map(|st| st.armed && st.config.enabled)
                    .unwrap_or(false);
                if !armed_and_enabled {
                    continue;
                }
                if let Err(err) = rt.run_ai_life_tick(false).await {
                    tracing::warn!(error = %err, "AI Life Loop tick failed");
                }
            }
        });
    }

    /// M13-2 (journal#273, journal#275): Runs one 0-LLM `world-sim` autonomous living-world step,
    /// commits the generated `WorldEvent` + optional directed `RelationshipEdge` updates to KG,
    /// propagates rumors, and broadcasts a `[WORLD]` native top-left HUD event.
    pub async fn run_world_sim_ticker_step(
        &self,
        force: bool,
    ) -> Result<Option<world_sim::WorldSimOutput>, String> {
        if !force {
            let armed = self
                .ai_life
                .lock()
                .map(|st| st.armed && st.config.enabled)
                .unwrap_or(false);
            if !armed {
                return Ok(None);
            }
        }

        let gt = {
            let g = self.current_game_time.lock().unwrap();
            if *g > 0.0 { *g } else { 1.0 }
        };

        let output = {
            let mut eng = self.world_sim.lock().unwrap();
            eng.step(&self.world_pack, gt)
        };
        let Some(out) = output else {
            return Ok(None);
        };

        if let Some(ref tr) = out.state_transition {
            self.debug_cb
                .emit(
                    "world_sim:state_transition",
                    serde_json::to_value(tr).unwrap_or_default(),
                )
                .await;
        }

        let head = self
            .ensure_head(gt)
            .await
            .map_err(|e| format!("ensure_head failed: {e}"))?;

        let engine_clone = self.world_sim.lock().unwrap().clone();
        let new_commit = engine_clone
            .apply_to_kg(self.kg.as_ref(), &head, &out)
            .await
            .map_err(|e| format!("world_sim apply_to_kg failed: {e}"))?;

        self.debug_cb
            .emit(
                "kg:commit_created",
                serde_json::json!({
                    "commit_id": new_commit,
                    "parent_id": head,
                    "summary": format!("WorldSim: {} @ {}", out.event.event_kind, out.event.location_id),
                    "save_label": serde_json::Value::Null,
                }),
            )
            .await;

        self.debug_cb
            .emit(
                "world_sim:event_generated",
                serde_json::json!({
                    "commit_id": new_commit,
                    "event_id": out.event.id,
                    "event_kind": out.event.event_kind,
                    "category": out.category,
                    "visibility": out.visibility,
                    "location_id": out.event.location_id,
                    "location_name": out.location_name,
                    "hud_summary": out.hud_summary,
                    "primary_npc": out.primary_npc_name,
                    "secondary_npc": out.secondary_npc_name,
                    "relationship_deltas": out.relationship_adjustments.len(),
                }),
            )
            .await;

        // M27-4 (#507, #520): Queue Visibility::Visible WorldSim staging into PendingScenarioQueue
        // so the physical scene materializes just-in-time when the player arrives in that settlement.
        if out.visibility == world_sim::EventVisibility::Visible
            && let Some(ref hint) = out.visible_staging
        {
            let dir = match hint {
                world_sim::VisibleStagingHint::SpawnActors {
                    archetype_id,
                    count,
                    hostile_to_player,
                } => consequence_engine::GameDirective::SpawnActors {
                    encounter_id: out.event.id.clone(),
                    archetype_id: archetype_id.clone(),
                    count: *count,
                    custom_name: None,
                    location_id: out.event.location_id.clone(),
                    hostile_to_player: *hostile_to_player,
                    faction_tag: Some(out.event.location_id.clone()),
                },
                world_sim::VisibleStagingHint::SpawnSkirmish {
                    side_a_archetype,
                    side_a_count,
                    side_b_archetype,
                    side_b_count,
                } => consequence_engine::GameDirective::SpawnSkirmish {
                    encounter_id: out.event.id.clone(),
                    location_id: out.event.location_id.clone(),
                    side_a_archetype_id: side_a_archetype.clone(),
                    side_a_count: *side_a_count,
                    side_a_label: None,
                    side_b_archetype_id: side_b_archetype.clone(),
                    side_b_count: *side_b_count,
                    side_b_label: None,
                    summary: out.hud_summary.clone(),
                },
            };
            if self.pending_scenarios.should_materialize_now(&out.event.location_id) {
                self.game_stream_adapter.materialize_directive(&dir, gt).await;
            } else {
                self.pending_scenarios.enqueue(&out.event.location_id, gt, dir);
            }
        }

        let distinct_covered = self
            .world_sim
            .lock()
            .map(|sim| {
                sim.all_settlement_states()
                    .iter()
                    .filter(|st| st.last_event_tick > 0)
                    .count()
            })
            .unwrap_or(0);
        self.debug_cb
            .emit(
                "worldsim:starvation_free_tick",
                serde_json::json!({
                    "event_id": out.event.id,
                    "event_kind": out.event.event_kind,
                    "category": out.category,
                    "visibility": out.visibility,
                    "location_id": out.event.location_id,
                    "distinct_settlements_covered": distinct_covered,
                }),
            )
            .await;

        let _ = self
            .orchestrator
            .advance_time_and_propagate(&new_commit, gt)
            .await;

        // M24-3 (#458) + M26-2 (#527, fixes #515) + journal#978: 100% localized WorldSim HUD
        let active_lang = self.language_tracker.effective().effective_code;
        let canonical_loc = domain::glossary::canonical_location_name(&out.location_name, &active_lang);
        let raw_hud = if active_lang.starts_with("ru") {
            localize_world_sim_hud_ru(&out, &canonical_loc)
        } else {
            out.hud_summary.clone()
        };
        let norm_summary = domain::glossary::normalize_localized_text(&raw_hud, &active_lang);
        let loc_changed = canonical_loc != out.location_name;
        if loc_changed || norm_summary.replacements > 0 {
            self.debug_cb
                .emit(
                    "localization:glossary_applied",
                    serde_json::json!({
                        "source": "world_sim",
                        "language": active_lang,
                        "original_location": out.location_name,
                        "canonical_location": canonical_loc,
                        "replacements": norm_summary.replacements + usize::from(loc_changed),
                    }),
                )
                .await;
        }
        let world_category = if active_lang.starts_with("ru") { "МИР" } else { "world" };
        self.push_overlay_event_with_hud(
            world_category,
            &canonical_loc,
            norm_summary.text,
            format!("{} ({})", out.event.event_kind, out.category),
            gt,
            Some(true),
        )
        .await;

        // Flush any courier letters whose cooldown window has elapsed, and check for ignored
        // consequences that should resolve autonomously (M24-3, #457, #459).
        let _ = self.game_stream_adapter.flush_due_couriers().await;
        let _ = self.consequence_director.run_cascade_cycle(gt, false).await;

        // M16-2: Automatically feed live `world-sim` events into the decoupled `ConsequenceDirector`
        // (rate-limited by `ConsequencePolicy::cooldown_secs` & `min_significance`).
        let signal = consequence_engine::InboundWorldSignal {
            signal_id: out.event.id.clone(),
            game_id: self.world_pack.game_id.clone(),
            event_kind: out.event.event_kind.clone(),
            category: out.category.clone(),
            location_id: out.event.location_id.clone(),
            location_name: out.location_name.clone(),
            summary: out.hud_summary.clone(),
            primary_actor_id: out.primary_npc_id.clone(),
            primary_actor_name: out.primary_npc_name.clone(),
            secondary_actor_id: out.secondary_npc_id.clone(),
            secondary_actor_name: out.secondary_npc_name.clone(),
            significance: out.event.significance,
            game_time_hours: gt,
            metadata: std::collections::HashMap::new(),
        };
        if let Err(err) = self
            .consequence_director
            .evaluate_signal(&signal, None, None, false)
            .await
        {
            tracing::warn!(error = %err, "ConsequenceDirector auto-evaluation failed");
        }

        Ok(Some(out))
    }

    /// M24-3 (#459): Returns current cadence config & live courier queue/cooldown status.
    pub fn sim_cadence_status(&self) -> SimCadenceStatus {
        let cfg = self.sim_cadence.lock().unwrap().clone();
        let gate = self.courier_gate.lock().unwrap();
        SimCadenceStatus {
            preset: cfg.preset,
            world_tick_interval_secs: cfg.world_tick_interval_secs,
            courier_cooldown_secs: cfg.courier_cooldown_secs,
            director_cooldown_secs: cfg.director_cooldown_secs,
            per_arc_cooldown_secs: cfg.per_arc_cooldown_secs,
            courier_batch_size: cfg.courier_batch_size,
            courier_batch_interval_secs: cfg.courier_batch_interval_secs,
            pending_courier_count: gate.queued.len(),
            courier_seconds_until_next: gate.seconds_until_next(),
        }
    }

    /// M24-3 (#459): Applies `Extreme`, `Normal` (300s courier cooldown), or custom cadence settings.
    pub fn update_sim_cadence(&self, req: SimCadenceUpdateRequest) -> SimCadenceStatus {
        let mut cfg = self.sim_cadence.lock().unwrap();
        if let Some(preset) = req.preset {
            match preset {
                SimCadencePreset::Extreme => *cfg = SimCadenceConfig::extreme(),
                SimCadencePreset::Normal => *cfg = SimCadenceConfig::normal(),
                SimCadencePreset::Custom => cfg.preset = SimCadencePreset::Custom,
            }
        }
        if let Some(v) = req.world_tick_interval_secs {
            cfg.world_tick_interval_secs = v.clamp(2, 600);
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        if let Some(v) = req.courier_cooldown_secs {
            cfg.courier_cooldown_secs = v.min(3600);
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        if let Some(v) = req.director_cooldown_secs {
            cfg.director_cooldown_secs = v.min(3600);
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        if let Some(v) = req.per_arc_cooldown_secs {
            cfg.per_arc_cooldown_secs = v.min(7200);
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        if let Some(v) = req.courier_batch_size {
            cfg.courier_batch_size = v.clamp(1, 5);
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        if let Some(v) = req.courier_batch_interval_secs {
            cfg.courier_batch_interval_secs = v.min(3600);
            cfg.courier_cooldown_secs = cfg.courier_batch_interval_secs;
            if req.preset.is_none() {
                cfg.preset = SimCadencePreset::Custom;
            }
        }
        let next_cfg = cfg.clone();
        drop(cfg);

        {
            let mut gate = self.courier_gate.lock().unwrap();
            gate.cooldown_secs = next_cfg.courier_cooldown_secs;
            gate.batch_size = next_cfg.courier_batch_size.clamp(1, 5);
        }
        let mut pol = self.consequence_director.policy();
        pol.cooldown_secs = next_cfg.director_cooldown_secs;
        pol.per_arc_cooldown_secs = next_cfg.per_arc_cooldown_secs;
        self.consequence_director.update_policy(pol);

        self.sim_cadence_status()
    }

    /// M24-3 (#457, #458): Runs one live Orchestrator cycle — cascades the newest active consequence
    /// (or resolves an expired one), or generates a fresh WorldSim signal and force-evaluates it.
    pub async fn run_orchestrator_cycle(
        &self,
    ) -> Result<Option<consequence_engine::ConsequencePlan>, String> {
        let gt = {
            let g = self.current_game_time.lock().unwrap();
            if *g > 0.0 { *g } else { 1.0 }
        };
        let _ = self.game_stream_adapter.flush_due_couriers().await;

        if let Some(child) = self
            .consequence_director
            .run_cascade_cycle(gt, true)
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(Some(child));
        }

        // No active parent consequence yet: run one stateful WorldSim step and force-evaluate it!
        if let Some(out) = self.run_world_sim_ticker_step(true).await? {
            let signal = consequence_engine::InboundWorldSignal {
                signal_id: out.event.id.clone(),
                game_id: self.world_pack.game_id.clone(),
                event_kind: out.event.event_kind.clone(),
                category: out.category.clone(),
                location_id: out.event.location_id.clone(),
                location_name: out.location_name.clone(),
                summary: out.hud_summary.clone(),
                primary_actor_id: out.primary_npc_id.clone(),
                primary_actor_name: out.primary_npc_name.clone(),
                secondary_actor_id: out.secondary_npc_id.clone(),
                secondary_actor_name: out.secondary_npc_name.clone(),
                significance: out.event.significance.max(0.80),
                game_time_hours: gt,
                metadata: std::collections::HashMap::new(),
            };
            if let consequence_engine::EvaluationOutcome::Triggered { plan, .. } = self
                .consequence_director
                .evaluate_signal(&signal, None, None, true)
                .await
                .map_err(|e| e.to_string())?
            {
                return Ok(Some(*plan));
            }
        }
        Ok(None)
    }

    /// M27-1 (#512): Steps the Tamriel-wide 9-province macro geopolitics engine, commits the
    /// invisible shadow event to KG with border-hold-only `[RUMOR]` ACL grants, and emits
    /// `geopolitics:macro_event_emitted`.
    pub async fn trigger_geopolitics_tick(
        &self,
        game_time_hours: f64,
    ) -> Result<Option<world_sim::MacroGeopoliticalOutput>, String> {
        let out = {
            let mut geo = self.geopolitics.lock().unwrap();
            geo.step(game_time_hours)
        };
        let Some(out) = out else {
            return Ok(None);
        };
        let head = self
            .ensure_head(game_time_hours)
            .await
            .map_err(|e| e.to_string())?;
        let new_commit = world_sim::commit_geopolitical_output(self.kg.as_ref(), &head, &out)
            .await
            .map_err(|e| e.to_string())?;

        self.debug_cb
            .emit(
                "geopolitics:macro_event_emitted",
                serde_json::json!({
                    "commit_id": new_commit,
                    "event_id": out.event.id,
                    "event_kind": out.event.event_kind,
                    "provinces": [out.province_a, out.province_b],
                    "entry_holds": out.entry_holds,
                    "macro_actors": out.macro_actors,
                    "trade": out.relation_after.trade,
                    "diplomacy": out.relation_after.diplomacy,
                    "tension": out.relation_after.tension,
                }),
            )
            .await;

        self.record_journal(
            Some(new_commit),
            "tamriel_geopolitics",
            format!(
                "[Tamriel: {} <-> {}] {}",
                out.province_a, out.province_b, out.event.summary
            ),
            serde_json::to_value(&out.relation_after).unwrap_or_default(),
        );
        Ok(Some(out))
    }

    /// M13-2 / M24-3: Spawns the Living World Ticker (dynamically reads `sim_cadence.world_tick_interval_secs`).
    pub fn spawn_world_sim_ticker(self: &Arc<Self>, interval_secs: u64) {
        {
            let mut cfg = self.sim_cadence.lock().unwrap();
            cfg.world_tick_interval_secs = interval_secs.clamp(2, 600);
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let secs = rt
                    .sim_cadence
                    .lock()
                    .map(|c| c.world_tick_interval_secs.clamp(2, 600))
                    .unwrap_or(5);
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                let armed_and_enabled = rt
                    .ai_life
                    .lock()
                    .map(|st| st.armed && st.config.enabled)
                    .unwrap_or(false);
                if !armed_and_enabled {
                    continue;
                }
                if let Err(err) = rt.run_world_sim_ticker_step(false).await {
                    tracing::warn!(error = %err, "Living World Ticker step failed");
                }
            }
        });
    }

    pub fn world_loop_status(&self) -> WorldLoopStatus {
        let meta = self.world_loop_meta.lock().unwrap();
        WorldLoopStatus {
            running: self.world_loop_running.load(Ordering::SeqCst),
            steps_completed: self.world_loop_steps.load(Ordering::SeqCst),
            seed: self.world_loop_seed.load(Ordering::SeqCst),
            game_time_hours: self.current_game_time(),
            interval_ms: meta.interval_ms,
            hours_step: meta.hours_step,
            events_per_step: meta.events_per_step,
            player_location: meta.player_location.clone(),
            total_events_generated: self.world_loop_events.load(Ordering::SeqCst),
            llm_calls: self.orchestrator.cost_tracker().snapshot().total_calls,
        }
    }

    /// Executes one deterministic Zero-LLM Offline World Simulation step (M9-2, journal#213):
    /// advances game time, generates off-screen world events/crimes across unspawned settlements,
    /// propagates rumor waves along Skyrim roads/factions, checks reputation escalations,
    /// and runs a zero-LLM social gossip tick. Makes **0 LLM calls**.
    pub async fn run_world_loop_step(
        &self,
        hours_step: f64,
        events_per_step: usize,
        player_location: &str,
    ) -> DomainResult<WorldLoopStepOutcome> {
        let step_hours = hours_step.clamp(0.5, 72.0);
        let next_gt = {
            let mut gt = self.current_game_time.lock().unwrap();
            *gt += step_hours;
            *gt
        };
        let mut head = self.ensure_head(next_gt).await?;
        let mut events_generated = Vec::new();
        let count = events_per_step.min(5);

        for _ in 0..count {
            let seed = self.world_loop_seed.fetch_add(1, Ordering::SeqCst);
            if let Some((next_cid, outcome, _cmds)) = self
                .orchestrator
                .run_offline_simulation_tick(&head, player_location, next_gt, seed)
                .await?
            {
                head = next_cid;
                events_generated.push(format!(
                    "{} @ {}",
                    outcome.event.event_kind, outcome.event.location_id
                ));
                self.world_loop_events.fetch_add(1, Ordering::SeqCst);
            }
        }

        let (head_after_rumor, rumor_grants) = self
            .orchestrator
            .advance_time_and_propagate(&head, next_gt)
            .await?;
        head = head_after_rumor;

        let head_before_esc = head.clone();
        let head_after_esc = self
            .check_and_commit_escalations(&head, next_gt)
            .await
            .unwrap_or_else(|_| head.clone());
        let escalations_triggered = usize::from(head_after_esc != head_before_esc);
        head = head_after_esc;

        let (head_after_gossip, gossip_grants) = self
            .orchestrator
            .run_social_gossip_tick(&head, next_gt)
            .await?;
        head = head_after_gossip;

        let steps_completed = self.world_loop_steps.fetch_add(1, Ordering::SeqCst) + 1;
        let llm_calls = self.orchestrator.cost_tracker().snapshot().total_calls;

        let outcome = WorldLoopStepOutcome {
            commit_id: head.clone(),
            game_time_hours: next_gt,
            steps_completed,
            events_generated: events_generated.clone(),
            new_rumor_grants: rumor_grants.len(),
            gossip_grants: gossip_grants.len(),
            escalations_triggered,
            llm_calls,
        };

        self.debug_cb
            .emit(
                "sim:offline_step_completed",
                serde_json::to_value(&outcome).unwrap_or_default(),
            )
            .await;

        self.record_journal(
            Some(head),
            "offline_world_step",
            format!(
                "Zero-LLM Step #{steps_completed} (t={next_gt:.1}h): {} event(s) [{}], {} rumor grants, {} gossip",
                events_generated.len(),
                events_generated.join(", "),
                rumor_grants.len(),
                gossip_grants.len()
            ),
            serde_json::to_value(&outcome).unwrap_or_default(),
        );

        Ok(outcome)
    }

    /// Starts the background Zero-LLM Offline World Simulation loop (idempotent if already running).
    pub fn start_world_loop(
        self: &Arc<Self>,
        interval_ms: u64,
        hours_step: f64,
        events_per_step: usize,
        player_location: String,
    ) -> WorldLoopStatus {
        let clamped_ms = interval_ms.clamp(500, 60_000);
        let clamped_hours = hours_step.clamp(0.5, 48.0);
        let clamped_events = events_per_step.min(3);
        {
            let mut meta = self.world_loop_meta.lock().unwrap();
            meta.interval_ms = clamped_ms;
            meta.hours_step = clamped_hours;
            meta.events_per_step = clamped_events;
            meta.player_location = player_location.clone();
        }
        if self.world_loop_running.swap(true, Ordering::SeqCst) {
            return self.world_loop_status();
        }
        let rt = Arc::clone(self);
        let stop = Arc::clone(&self.world_loop_stop);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.notified() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(clamped_ms)) => {
                        if !rt.world_loop_running.load(Ordering::SeqCst) {
                            break;
                        }
                        let _ = rt.run_world_loop_step(clamped_hours, clamped_events, &player_location).await;
                    }
                }
            }
            rt.world_loop_running.store(false, Ordering::SeqCst);
        });
        self.world_loop_status()
    }

    /// Stops the background Zero-LLM Offline World Simulation loop cleanly.
    pub fn stop_world_loop(&self) -> WorldLoopStatus {
        self.world_loop_running.store(false, Ordering::SeqCst);
        self.world_loop_stop.notify_waiters();
        self.world_loop_status()
    }

    pub fn connected_ws_clients(&self) -> usize {
        self.connected_clients.load(Ordering::SeqCst)
    }

    /// Subscribes to native SKSE `GameEvent::WatchedActorCallback` broadcasts (M60-3).
    pub fn subscribe_watched_callbacks(&self) -> broadcast::Receiver<WatchedActorCallbackRecord> {
        self.watched_cb_tx.subscribe()
    }

    /// Registers or updates watched NPCs & Action Graph phase in SKSE (`GameCommand::WatchActors`),
    /// emitting `action_graph:watch_registered` (M60-3, journal#1068, #1072, #1079).
    /// When `reset_to_idle` is true, SKSE reads live ActorState and cleanly resets the active NPC to IDLE.
    pub async fn emit_watch_actors(
        &self,
        plan_id: &str,
        phase: domain::WatchPhase,
        primary_actor_id: &str,
        target_actor_id: Option<&str>,
        next_actor_id: Option<&str>,
        reset_to_idle: bool,
    ) {
        let _ = self
            .push_game_command(domain::GameCommand::WatchActors {
                plan_id: plan_id.to_string(),
                phase,
                primary_actor_id: primary_actor_id.to_string(),
                target_actor_id: target_actor_id.map(ToString::to_string),
                next_actor_id: next_actor_id.map(ToString::to_string),
                reset_to_idle,
            })
            .await;
        self.debug_cb
            .emit(
                "action_graph:watch_registered",
                serde_json::json!({
                    "plan_id": plan_id,
                    "phase": phase.as_str(),
                    "primary_actor_id": primary_actor_id,
                    "target_actor_id": target_actor_id,
                    "next_actor_id": next_actor_id,
                    "reset_to_idle": reset_to_idle,
                }),
            )
            .await;
    }

    pub fn recent_command_acks(&self) -> Vec<CommandAckRecord> {
        self.recent_acks
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    pub fn subscribe_acks(&self) -> broadcast::Receiver<CommandAckRecord> {
        self.ack_tx.subscribe()
    }

    /// M52-2 (journal#919, #921, #923): Waits asynchronously for an `approach_actor`
    /// `CommandAck` matching `request_id` (subscribed BEFORE pushing the command to avoid races),
    /// while polling live combat interrupts and the optional `speech_unlock_distance_m` (`<= 5.0m`)
    /// early-unlock proximity rule.
    pub async fn wait_for_approach_arrival(
        &self,
        mut ack_rx: broadcast::Receiver<CommandAckRecord>,
        request_id: &str,
        actor_id: &str,
        target_id: &str,
        speech_unlock_distance_m: f32,
        timeout: std::time::Duration,
    ) -> ApproachWaitOutcome {
        if let Some(existing) = self
            .recent_command_acks()
            .into_iter()
            .find(|r| r.request_id == request_id)
        {
            return if existing.success {
                ApproachWaitOutcome::Arrived(existing.detail)
            } else {
                ApproachWaitOutcome::Failed(existing.detail)
            };
        }

        let deadline = if timeout.is_zero() {
            None
        } else {
            Some(tokio::time::Instant::now() + timeout)
        };
        let mut poll = tokio::time::interval(std::time::Duration::from_millis(150));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut watched_rx = self.subscribe_watched_callbacks();
        let actor_canon = self.resolve_cached_canonical_id(actor_id);
        let target_canon = self.resolve_cached_canonical_id(target_id);
        let matches_actor = |id: &str| {
            id.eq_ignore_ascii_case(actor_id) || id.eq_ignore_ascii_case(&actor_canon)
        };
        let matches_target = |id: &str| {
            id.eq_ignore_ascii_case(target_id) || id.eq_ignore_ascii_case(&target_canon)
        };

        loop {
            if let Some(dl) = deadline
                && tokio::time::Instant::now() >= dl
            {
                return ApproachWaitOutcome::Timeout;
            }
            tokio::select! {
                wcb = watched_rx.recv() => {
                    if let Ok(ev) = wcb
                        && (matches_actor(&ev.actor_id) || matches_target(&ev.actor_id))
                    {
                        match ev.event_kind {
                            domain::WatchedActorEventKind::PathComplete
                                if matches_actor(&ev.actor_id)
                                    && speech_unlock_distance_m > 0.0
                                    && ev
                                        .distance_m
                                        .is_some_and(|d| d >= 0.0 && d <= speech_unlock_distance_m) =>
                            {
                                return ApproachWaitOutcome::WithinSpeechRange(
                                    ev.distance_m.unwrap_or(0.0),
                                );
                            }
                            domain::WatchedActorEventKind::CombatStarted
                            | domain::WatchedActorEventKind::Bleedout => {
                                self.debug_cb
                                    .emit(
                                        "action_graph:paused_by_game_event",
                                        serde_json::json!({
                                            "plan_id": ev.plan_id,
                                            "actor_id": ev.actor_id,
                                            "event_kind": ev.event_kind.as_str(),
                                            "reason": "combat_started",
                                        }),
                                    )
                                    .await;
                                return ApproachWaitOutcome::Interrupted(
                                    domain::InterruptReason::CombatStarted,
                                );
                            }
                            domain::WatchedActorEventKind::Died => {
                                self.debug_cb
                                    .emit(
                                        "action_graph:paused_by_game_event",
                                        serde_json::json!({
                                            "plan_id": ev.plan_id,
                                            "actor_id": ev.actor_id,
                                            "event_kind": ev.event_kind.as_str(),
                                            "reason": "actor_died",
                                        }),
                                    )
                                    .await;
                                return ApproachWaitOutcome::Interrupted(
                                    domain::InterruptReason::ActorDied,
                                );
                            }
                            domain::WatchedActorEventKind::PlayerActivated
                                if matches_actor(&ev.actor_id) =>
                            {
                                self.debug_cb
                                    .emit(
                                        "action_graph:paused_by_game_event",
                                        serde_json::json!({
                                            "plan_id": ev.plan_id,
                                            "actor_id": ev.actor_id,
                                            "event_kind": ev.event_kind.as_str(),
                                            "reason": "player_activated",
                                        }),
                                    )
                                    .await;
                                return ApproachWaitOutcome::Interrupted(
                                    domain::InterruptReason::PlayerPreempted,
                                );
                            }
                            _ => {}
                        }
                    }
                }
                recv = ack_rx.recv() => {
                    match recv {
                        Ok(rec) if rec.request_id == request_id => {
                            return if rec.success {
                                ApproachWaitOutcome::Arrived(rec.detail)
                            } else {
                                ApproachWaitOutcome::Failed(rec.detail)
                            };
                        }
                        Err(broadcast::error::RecvError::Closed) => return ApproachWaitOutcome::Timeout,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if let Some(existing) = self
                                .recent_command_acks()
                                .into_iter()
                                .find(|r| r.request_id == request_id)
                            {
                                return if existing.success {
                                    ApproachWaitOutcome::Arrived(existing.detail)
                                } else {
                                    ApproachWaitOutcome::Failed(existing.detail)
                                };
                            }
                        }
                        _ => {}
                    }
                }
                _ = poll.tick() => {
                    if let Some(existing) = self
                        .recent_command_acks()
                        .into_iter()
                        .find(|r| r.request_id == request_id)
                    {
                        return if existing.success {
                            ApproachWaitOutcome::Arrived(existing.detail)
                        } else {
                            ApproachWaitOutcome::Failed(existing.detail)
                        };
                    }
                    if self.connected_ws_clients() == 0 {
                        return ApproachWaitOutcome::Failed("game_disconnected".to_string());
                    }
                    if let Some(obs) = self.orchestrator.live_perception().get_fresh(&actor_id.to_string()) {
                        if obs.npc_in_combat {
                            return ApproachWaitOutcome::Interrupted(domain::InterruptReason::CombatStarted);
                        }
                        if speech_unlock_distance_m > 0.0
                            && target_id.eq_ignore_ascii_case("player")
                            && obs.distance_to_player_meters <= speech_unlock_distance_m
                        {
                            return ApproachWaitOutcome::WithinSpeechRange(obs.distance_to_player_meters);
                        }
                    }
                }
            }
        }
    }

    pub fn list_template_quests(&self) -> Vec<ActiveTemplateQuest> {
        self.quest_templates
            .lock()
            .map(|e| e.list_quests())
            .unwrap_or_default()
    }

    /// Evaluates due NPC harness callbacks (Zero-LLM Layer-1 guards + INV-4), runs
    /// `ProactiveCallback` wakeups for callbacks that pass, and pushes any resulting
    /// `GameCommand`s to connected WebSocket clients (journal#158).
    pub async fn tick_scheduler(
        &self,
        now_wall_ms_override: Option<u64>,
        game_time_override: Option<f64>,
    ) -> DomainResult<Vec<GameCommand>> {
        let now_ms = now_wall_ms_override.unwrap_or_else(domain::current_wall_ms);
        let current_gt = game_time_override.unwrap_or_else(|| {
            self.current_game_time
                .lock()
                .map(|g| *g)
                .unwrap_or(0.0)
        });
        let head = self.ensure_head(current_gt).await?;
        let (next_head, commands) = self
            .orchestrator
            .tick_scheduler(&head, now_ms, current_gt)
            .await?;
        if !commands.is_empty() {
            self.record_journal(
                Some(next_head),
                "scheduler_tick",
                format!("Scheduler fired {} command(s)", commands.len()),
                serde_json::json!({ "command_count": commands.len(), "game_time": current_gt }),
            );
            for cmd in &commands {
                let _ = self.push_game_command(cmd.clone()).await;
            }
        }
        Ok(commands)
    }

    /// Runs lazy asynchronous worldview synthesis for a specific NPC or all living named NPCs
    /// in `location_id`, pushing any emitted `NpcSpeakAmbient` monologues to connected Skyrim WS clients (journal#104, journal#187).
    pub async fn run_worldview_tick(
        &self,
        location_id: Option<&str>,
        npc_id: Option<&str>,
        game_time_override: Option<f64>,
    ) -> DomainResult<domain::WorldviewSynthesisOutcome> {
        let current_gt = game_time_override.unwrap_or_else(|| {
            self.current_game_time
                .lock()
                .map(|g| *g)
                .unwrap_or(0.0)
        });
        let head = self.ensure_head(current_gt).await?;
        let cfg = domain::WorldviewSynthesisConfig::default();

        let outcome = if let Some(nid) = npc_id {
            self.orchestrator
                .synthesize_worldview_for_npc(&head, &nid.to_string(), current_gt, &cfg)
                .await?
        } else if let Some(loc) = location_id {
            self.orchestrator
                .synthesize_worldview_for_location(&head, loc, current_gt, &cfg)
                .await?
        } else {
            return Err(DomainError::ActionRejected(
                "run_worldview_tick requires either npc_id or location_id".into(),
            ));
        };

        if !outcome.opinions.is_empty() {
            self.record_journal(
                Some(outcome.new_commit_id.clone()),
                "worldview_synthesized",
                format!(
                    "Synthesized {} worldview opinion(s) ({} ambient monologue(s))",
                    outcome.opinions.len(),
                    outcome.commands.len()
                ),
                serde_json::to_value(&outcome.opinions).unwrap_or_default(),
            );
        }
        for cmd in &outcome.commands {
            let _ = self.push_game_command(cmd.clone()).await;
        }
        Ok(outcome)
    }

    /// Starts a portable template quest (decoupled from KG), emits `quest:template_started`,
    /// and pushes its setup `GameCommand`s to connected game clients (DEV-6).
    pub async fn start_template_quest(
        &self,
        req: QuestTemplateRequest,
    ) -> (ActiveTemplateQuest, usize) {
        let (active, cmds) = {
            let mut engine = self.quest_templates.lock().unwrap();
            engine.start_quest(req)
        };
        self.debug_cb
            .emit(
                "quest:template_started",
                serde_json::to_value(&active).unwrap_or_default(),
            )
            .await;
        self.record_journal(
            None,
            "template_quest_started",
            format!("Template Quest Started: {} ({})", active.title, active.quest_id),
            serde_json::to_value(&active).unwrap_or_default(),
        );
        let mut max_receivers = 0;
        for cmd in cmds {
            let r = self.push_game_command(cmd).await;
            if r > max_receivers {
                max_receivers = r;
            }
        }
        (active, max_receivers)
    }

    /// M54-4 (journal#943, #947): Validates an NPC's `offer_dynamic_quest` tool call against
    /// their `NpcSocialTier` and live KG relationship score, materializes it via
    /// `start_template_quest` + native `BindNativeQuestSlot`, and emits `quest:npc_authored_started`.
    pub async fn handle_offer_dynamic_quest(
        &self,
        npc_id: &str,
        args: &serde_json::Value,
    ) -> Result<domain::InstantiatedNpcQuest, domain::QuestOfferRejection> {
        let offer_req = domain::parse_npc_quest_offer_request(args).ok_or_else(|| {
            domain::QuestOfferRejection::UnknownTemplate {
                template_id: "<missing>".into(),
            }
        })?;
        let gt = self.current_game_time();
        let head = self
            .ensure_head(gt)
            .await
            .unwrap_or_else(|_| "root".to_string());
        let npc = self
            .kg
            .get_npc(&head, &npc_id.to_string())
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| domain::NpcProfile {
                id: npc_id.to_string(),
                name: npc_id.to_string(),
                race: "Nord".into(),
                gender: "Male".into(),
                current_location: "whiterun".to_string(),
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
            });

        // Query live KG relationship score (falling back to npc.player_relationship)
        let rel_score = self
            .kg
            .get_relationship(&head, &npc.id, "player")
            .await
            .map(|r| r.score)
            .unwrap_or(npc.player_relationship);

        let inst = domain::validate_npc_quest_offer(&npc, rel_score, &offer_req)?;

        // Materialize via template quest engine + native Skyrim quest slot (Menu -> Quests)
        let (_active, _) = self
            .start_template_quest(inst.template_request.clone())
            .await;
        let _ = self
            .push_game_command(GameCommand::BindNativeQuestSlot {
                request_id: format!(
                    "req_qbind_npc_{}",
                    &Uuid::new_v4().simple().to_string()[..8]
                ),
                quest_id: inst.quest_id.clone(),
                slot_index: 0,
                title: inst.title.clone(),
                summary: format!("{} ({})", inst.objective_summary, inst.giver_name),
                objective_text: inst.objective_summary.clone(),
                target_location_id: inst.location_hint.clone(),
            })
            .await;

        self.debug_cb
            .emit(
                "quest:npc_authored_started",
                serde_json::to_value(&inst).unwrap_or_default(),
            )
            .await;
        self.record_journal(
            Some(head),
            "npc_authored_quest_started",
            format!(
                "NPC-Authored Quest Started by {}: {} [{}] (reward {}g)",
                inst.giver_name, inst.title, inst.template_id, inst.reward_gold
            ),
            serde_json::to_value(&inst).unwrap_or_default(),
        );
        Ok(inst)
    }

    /// M58-2 (journal#1013, #1015, #1018): Persists a word-of-mouth rumor, local news, or
    /// deliberate honeypot bait (`spread_word` / `seed_rumor`) into the save-versioned KG as
    /// both a `NodeKind::Gossip` node and a propagatable `WorldEvent` scoped strictly to the
    /// seeder NPC and nearby witnesses (`INV-1`), and emits `rumor:seeded`.
    pub async fn handle_seed_rumor(
        &self,
        npc_id: &str,
        fallback_location_id: &str,
        args: &serde_json::Value,
    ) -> DomainResult<SeededRumorOutcome> {
        let req = domain::parse_seed_rumor_request(args).ok_or_else(|| {
            domain::DomainError::ActionRejected(
                "spread_word requires non-empty 'topic' and 'summary'".into(),
            )
        })?;
        let gt = self.current_game_time();
        let head = self.ensure_head(gt).await?;
        let npc = self
            .kg
            .get_npc(&head, &npc_id.to_string())
            .await
            .ok()
            .flatten();
        let seeder_name = npc
            .as_ref()
            .map(|n| n.name.clone())
            .unwrap_or_else(|| npc_id.to_string());
        let origin_location = req
            .origin_location
            .clone()
            .or_else(|| {
                npc.as_ref()
                    .map(|n| n.current_location.clone())
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| {
                if fallback_location_id.trim().is_empty() {
                    "whiterun".to_string()
                } else {
                    fallback_location_id.trim().to_ascii_lowercase()
                }
            })
            .trim()
            .to_ascii_lowercase();

        // INV-1: Gather the seeder NPC + any nearby living NPCs who overheard the seeding.
        let mut witness_ids: Vec<String> = vec![npc_id.to_string()];
        if let Some(obs) = self
            .orchestrator
            .live_perception()
            .get_fresh(&npc_id.to_string())
        {
            for near in obs.nearby_living_npcs {
                if !witness_ids.contains(&near) {
                    witness_ids.push(near);
                }
            }
        }

        let rumor_id = format!("rumor_seed_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let mut metadata = std::collections::HashMap::new();
        metadata.insert("seeded_rumor".into(), serde_json::json!(true));
        metadata.insert("rumor_kind".into(), serde_json::json!(req.rumor_kind.as_str()));
        metadata.insert("is_bait".into(), serde_json::json!(req.is_bait));
        metadata.insert("target_archetype".into(), serde_json::json!(req.target_archetype));
        metadata.insert(
            "rendezvous_location".into(),
            serde_json::json!(req.rendezvous_location),
        );
        metadata.insert("origin_location".into(), serde_json::json!(origin_location));
        metadata.insert("seeder_npc_id".into(), serde_json::json!(npc_id));
        metadata.insert("seeder_npc_name".into(), serde_json::json!(seeder_name));
        metadata.insert("hops_reached".into(), serde_json::json!(0u32));
        metadata.insert("bait_triggered".into(), serde_json::json!(false));
        metadata.insert("willing_to_share".into(), serde_json::json!(true));
        metadata.insert("provenance".into(), serde_json::json!("seeded_rumor"));

        let rumor_node = domain::GraphNode {
            id: rumor_id.clone(),
            kind: domain::NodeKind::Gossip,
            label: req.topic.clone(),
            summary: req.summary.clone(),
            game_time: gt,
            metadata,
        };

        let local_alias = self
            .orchestrator
            .acquaintance_store()
            .known_alias_for_location(&origin_location);
        let is_ru = self
            .orchestrator
            .language_tracker()
            .effective()
            .effective_code
            .eq_ignore_ascii_case("ru");
        let stamped_rumor_summary = domain::stamp_local_alias_in_summary(
            &format!("{}: {}", req.topic, req.summary),
            local_alias.as_deref(),
            is_ru,
        );

        let world_event = domain::WorldEvent {
            id: rumor_id.clone(),
            event_kind: if req.is_bait {
                "seeded_rumor_bait".to_string()
            } else {
                "seeded_rumor".to_string()
            },
            actor_id: npc_id.to_string(),
            location_id: origin_location.clone(),
            game_time: gt,
            summary: stamped_rumor_summary,
            significance: if req.is_bait { 0.85 } else { 0.45 },
            perception_radius_meters: 18.0,
            perception_channel: domain::PerceptionChannel::Hearing,
            propagation_radius: if req.is_bait {
                domain::PropagationRadius::Unbounded
            } else {
                domain::PropagationRadius::MaxHops(2)
            },
            reputation_delta: 0.0,
            witnesses: witness_ids.clone(),
            involved_factions: npc
                .as_ref()
                .map(|n| n.factions.clone())
                .unwrap_or_default(),
        };

        let mut deltas = vec![
            domain::GraphDelta::UpsertNode(rumor_node),
            domain::GraphDelta::RecordWorldEvent(world_event),
        ];
        for wid in &witness_ids {
            deltas.push(domain::GraphDelta::GrantAcl(domain::AclGrant {
                node_id: rumor_id.clone(),
                scope: AclScope::Npc(wid.clone()),
                known_since_game_time: gt,
                certainty: 0.90,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::SeededRumor {
                    seeder_name: seeder_name.clone(),
                    rumor_kind: req.rumor_kind.as_str().to_string(),
                    is_bait: req.is_bait,
                }),
            }));
        }

        let next_head = self
            .kg
            .append_commit(
                &head,
                gt,
                format!(
                    "Word of mouth seeded by {} [{}]: {}",
                    seeder_name,
                    req.rumor_kind.as_str(),
                    req.topic
                ),
                None,
                deltas,
            )
            .await?;
        self.kg.checkout(&next_head).await?;

        let outcome = SeededRumorOutcome {
            rumor_id: rumor_id.clone(),
            commit_id: next_head.clone(),
            topic: req.topic.clone(),
            summary: req.summary.clone(),
            rumor_kind: req.rumor_kind.as_str().to_string(),
            is_bait: req.is_bait,
            target_archetype: req.target_archetype.clone(),
            rendezvous_location: req.rendezvous_location.clone(),
            origin_location: origin_location.clone(),
            seeder_npc_id: npc_id.to_string(),
            seeder_npc_name: seeder_name.clone(),
            witness_count: witness_ids.len(),
        };

        self.debug_cb
            .emit(
                "rumor:seeded",
                serde_json::to_value(&outcome).unwrap_or_default(),
            )
            .await;
        self.record_journal(
            Some(next_head),
            "rumor_seeded",
            format!(
                "{} spread word [{}] in {}: {}",
                seeder_name,
                req.rumor_kind.as_str(),
                origin_location,
                req.topic
            ),
            serde_json::to_value(&outcome).unwrap_or_default(),
        );
        self.push_overlay_event(
            "rumor",
            &seeder_name,
            format!("Spread word [{}]: {}", req.rumor_kind.as_str(), req.topic),
            format!("loc={origin_location} bait={}", req.is_bait),
            gt,
        )
        .await;

        let display_seeder = domain::spoken_npc_name(&seeder_name);
        let lang_code = self.language_tracker.effective().effective_code;
        let hud_text = if lang_code.eq_ignore_ascii_case("ru") {
            match req.rumor_kind.as_str() {
                "news" => format!("[НОВОСТЬ] {} пустил весть: {}", display_seeder, req.topic),
                "bait" => format!(
                    "[СЛУХ-ПРИМАНКА] {} пустил слух: {}",
                    display_seeder, req.topic
                ),
                _ => format!("[СЛУХ] {} пустил слух: {}", display_seeder, req.topic),
            }
        } else {
            match req.rumor_kind.as_str() {
                "news" => format!("[NEWS] {} spread word: {}", display_seeder, req.topic),
                "bait" => format!(
                    "[BAIT RUMOR] {} spread a rumor: {}",
                    display_seeder, req.topic
                ),
                _ => format!("[RUMOR] {} spread a rumor: {}", display_seeder, req.topic),
            }
        };
        self.push_game_command(GameCommand::ShowNotification { text: hud_text })
            .await;

        Ok(outcome)
    }

    /// M58-2 (journal#1013, #1015, #1017): Evaluates propagated seeded bait rumors. Once a
    /// honeypot rumor reaches `hops >= 2` (or `>= 2` distinct settlements), fires idempotently:
    /// 1. Marks `bait_triggered = true` in the KG,
    /// 2. Registers a living, talkable antagonist NPC profile in the KG (`#1017`),
    /// 3. Emits `rumor:director_bite_triggered`,
    /// 4. Dispatches a personalized `WICourier` trap letter + deferred `QuestLifecycleEngine`
    ///    registration (strictly bound on `BookOpened` per M38-3, emitting `quest:deferred_until_letter_read`),
    /// 5. Queues a **non-hostile (`hostile_to_player: false`)** antagonist spawn in
    ///    `PendingScenarioQueue[rendezvous_location]` so the player can negotiate, bluff, ally,
    ///    double-cross, or fight dynamically!
    pub async fn evaluate_seeded_rumor_bites(
        &self,
        head: &str,
        game_time_hours: f64,
    ) -> DomainResult<Vec<RumorBiteOutcome>> {
        let mut current_head = head.to_string();
        let full = self.kg.query_full(&current_head).await?;
        let mut bites = Vec::new();
        let lang_code = self.language_tracker.effective().effective_code;

        for node in &full.nodes {
            if node.kind != domain::NodeKind::Gossip {
                continue;
            }
            let is_seeded = node
                .metadata
                .get("seeded_rumor")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let is_bait = node
                .metadata
                .get("is_bait")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let already_triggered = node
                .metadata
                .get("bait_triggered")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !is_seeded || !is_bait || already_triggered {
                continue;
            }

            let origin_location = node
                .metadata
                .get("origin_location")
                .and_then(|v| v.as_str())
                .unwrap_or("whiterun")
                .to_ascii_lowercase();

            let mut max_hops: u32 = 0;
            let mut reached_locations: Vec<String> = Vec::new();
            for g in &full.grants {
                if g.node_id != node.id {
                    continue;
                }
                if let AclScope::Location(loc) = &g.scope {
                    let loc_norm = loc.trim().to_ascii_lowercase();
                    if !loc_norm.is_empty() && !reached_locations.contains(&loc_norm) {
                        reached_locations.push(loc_norm);
                    }
                }
                if let Some(domain::EpistemicProvenance::RumorViaRoad { hops, .. }) = &g.provenance
                {
                    if *hops > max_hops {
                        max_hops = *hops;
                    }
                }
            }
            reached_locations.sort();

            if max_hops < 2 && reached_locations.len() < 2 {
                continue;
            }

            let archetype = node
                .metadata
                .get("target_archetype")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "necromancer".to_string());
            let rendezvous_location = node
                .metadata
                .get("rendezvous_location")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    reached_locations
                        .iter()
                        .find(|l| **l != origin_location)
                        .cloned()
                })
                .unwrap_or_else(|| "riverwood".to_string());

            let short_tag = &Uuid::new_v4().simple().to_string()[..8];
            let antagonist_npc_id = format!("lured_{archetype}_{short_tag}");
            let antagonist_name = if lang_code == "ru" {
                match archetype.as_str() {
                    "necromancer" => "Малкор Некромант".to_string(),
                    "bandit" => "Райгар Главарь".to_string(),
                    "thalmor_agent" => "Элендир Юстициар".to_string(),
                    _ => format!("Загадочный {archetype}"),
                }
            } else {
                match archetype.as_str() {
                    "necromancer" => "Malkor the Necromancer".to_string(),
                    "bandit" => "Raigar the Cutthroat".to_string(),
                    "thalmor_agent" => "Elendir the Justiciar".to_string(),
                    _ => format!("Mysterious {archetype}"),
                }
            };

            let arc_id = format!("arc_bait_{short_tag}");
            let quest_id = format!("quest_{arc_id}");
            let encounter_id = format!("enc_bait_{short_tag}");

            // 1. Mark rumor node bait_triggered=true + register living, talkable antagonist in KG (#1017).
            let mut updated_node = node.clone();
            updated_node
                .metadata
                .insert("bait_triggered".into(), serde_json::json!(true));
            updated_node
                .metadata
                .insert("hops_reached".into(), serde_json::json!(max_hops));
            updated_node
                .metadata
                .insert("arc_id".into(), serde_json::json!(arc_id));
            updated_node.metadata.insert(
                "antagonist_npc_id".into(),
                serde_json::json!(antagonist_npc_id),
            );
            updated_node.metadata.insert(
                "rendezvous_location".into(),
                serde_json::json!(rendezvous_location),
            );

            let antagonist_profile = domain::NpcProfile {
                id: antagonist_npc_id.clone(),
                name: antagonist_name.clone(),
                race: "Breton".into(),
                gender: "Male".into(),
                current_location: rendezvous_location.clone(),
                factions: vec![archetype.clone()],
                traits: vec!["calculating".into(), "ambitious".into(), "suspicious".into()],
                base_lore: format!(
                    "Drawn to {rendezvous_location} after hearing rumors across Skyrim about '{}': {}. Willing to negotiate, bargain, or strike a deal before resorting to violence.",
                    node.label, node.summary
                ),
                player_relationship: 0.0,
                capabilities: vec![
                    "give_currency".into(),
                    "request_currency".into(),
                    "attack_target".into(),
                    "adjust_relationship".into(),
                    domain::TOOL_SPREAD_WORD.into(),
                    domain::TOOL_OFFER_DYNAMIC_QUEST.into(),
                ],
                voice_profile: None,
                backstory: format!(
                    "Tracked word of mouth about '{}' across {} settlements and sent a courier letter to arrange a private meeting in {}.",
                    node.label,
                    reached_locations.len().max(max_hops as usize),
                    rendezvous_location
                ),
                motivations: vec![
                    format!("Acquire or verify the rumored prize: {}", node.label),
                    "Protect own power and retaliate if double-crossed".into(),
                ],
                values_and_taboos: vec!["Despises being cheated or ambushed".into()],
                speech_style: "Measured, sharp, pragmatic, cautious in negotiations".into(),
                social_links: vec![],
                knowledge_boundaries: vec![],
                quest_archetypes: vec![],
                is_dead: false,
                birthsign: None,
                mood_score: 50,
            };

            let next_head = self
                .kg
                .append_commit(
                    &current_head,
                    game_time_hours,
                    format!(
                        "Seeded bait rumor '{}' bit by {} at {}",
                        node.label, antagonist_name, rendezvous_location
                    ),
                    None,
                    vec![
                        domain::GraphDelta::UpsertNode(updated_node),
                        domain::GraphDelta::UpsertNpc(antagonist_profile),
                        domain::GraphDelta::GrantAcl(domain::AclGrant {
                            node_id: node.id.clone(),
                            scope: AclScope::Npc(antagonist_npc_id.clone()),
                            known_since_game_time: game_time_hours,
                            certainty: 0.85,
                            distortion_note: None,
                            provenance: Some(domain::EpistemicProvenance::RumorViaRoad {
                                origin_location: origin_location.clone(),
                                hops: max_hops.max(2),
                                from_location: reached_locations.last().cloned(),
                            }),
                        }),
                    ],
                )
                .await?;
            current_head = next_head.clone();
            self.kg.checkout(&next_head).await?;

            let outcome = RumorBiteOutcome {
                rumor_id: node.id.clone(),
                topic: node.label.clone(),
                hops_reached: max_hops,
                reached_locations: reached_locations.clone(),
                archetype: archetype.clone(),
                antagonist_npc_id: antagonist_npc_id.clone(),
                antagonist_name: antagonist_name.clone(),
                rendezvous_location: rendezvous_location.clone(),
                quest_id: quest_id.clone(),
                arc_id: arc_id.clone(),
                hostile_to_player: false,
            };

            // 2. Emit planned callback `rumor:director_bite_triggered`.
            self.debug_cb
                .emit(
                    "rumor:director_bite_triggered",
                    serde_json::to_value(&outcome).unwrap_or_default(),
                )
                .await;

            // 3. Dispatch personalized WICourier trap letter + deferred QuestLifecycleEngine
            //    registration (bound strictly on BookOpened per M38-3 -> emits `quest:deferred_until_letter_read`).
            let (letter_title, letter_body) = if lang_code == "ru" {
                (
                    format!("Деловое предложение: {}", node.label),
                    format!(
                        "До меня дошли слухи о том, что касается '{}'. ({})\n\nЯ готов заплатить щедро — или заключить взаимовыгодную сделку. Приходи в {} и поговорим с глазу на глаз. Я не ищу драки, если ты пришёл торговать, а не предавать.\n\n— {}",
                        node.label, node.summary, rendezvous_location, antagonist_name
                    ),
                )
            } else {
                (
                    format!("A Private Offer: {}", node.label),
                    format!(
                        "Word reached me on the roads concerning '{}'. ({})\n\nI am prepared to pay handsomely — or strike a mutually useful bargain. Meet me in {} to discuss terms face to face. I have no quarrel with you so long as you deal honestly.\n\n— {}",
                        node.label, node.summary, rendezvous_location, antagonist_name
                    ),
                )
            };

            let courier_dir = consequence_engine::GameDirective::DeliverContract {
                quest_id: quest_id.clone(),
                sender: antagonist_name.clone(),
                title: letter_title,
                body: letter_body,
                target_location_id: rendezvous_location.clone(),
                reward_currency: 350,
                arc_id: Some(arc_id.clone()),
                part_number: 1,
            };
            self.game_stream_adapter
                .materialize_directive(&courier_dir, game_time_hours)
                .await;

            // 4. Queue non-hostile negotiable antagonist spawn at rendezvous_location (#1017).
            let spawn_dir = consequence_engine::GameDirective::SpawnActors {
                encounter_id,
                archetype_id: archetype.clone(),
                count: 1,
                custom_name: Some(antagonist_name.clone()),
                location_id: rendezvous_location.clone(),
                hostile_to_player: false,
                faction_tag: Some(archetype.clone()),
            };
            self.pending_scenarios
                .enqueue(&rendezvous_location, game_time_hours, spawn_dir);

            // 5. Notify overarching ConsequenceDirector world arc ledger.
            let mut sig_meta = std::collections::HashMap::new();
            sig_meta.insert("rumor_id".into(), serde_json::json!(node.id));
            sig_meta.insert("topic".into(), serde_json::json!(node.label));
            sig_meta.insert("archetype".into(), serde_json::json!(archetype));
            sig_meta.insert(
                "antagonist_npc_id".into(),
                serde_json::json!(antagonist_npc_id),
            );
            sig_meta.insert(
                "rendezvous_location".into(),
                serde_json::json!(rendezvous_location),
            );
            self.spawn_director_signal(consequence_engine::InboundWorldSignal {
                signal_id: format!("sig_bait_{short_tag}"),
                game_id: self.world_pack.game_id.clone(),
                event_kind: "seeded_rumor_bait".into(),
                category: "rumor_bait".into(),
                location_id: rendezvous_location.clone(),
                location_name: rendezvous_location.clone(),
                game_time_hours,
                significance: 0.90,
                summary: format!(
                    "{} took the bait on rumor '{}' after {} hop(s) and sent a courier to meet at {}.",
                    antagonist_name, node.label, max_hops, rendezvous_location
                ),
                primary_actor_id: Some(antagonist_npc_id.clone()),
                primary_actor_name: Some(antagonist_name.clone()),
                secondary_actor_id: None,
                secondary_actor_name: None,
                metadata: sig_meta,
            });

            self.record_journal(
                Some(current_head.clone()),
                "rumor_director_bite",
                format!(
                    "Antagonist {} bit on bait rumor '{}' (hops={}) -> courier sent, non-hostile rendezvous queued at {}",
                    antagonist_name, node.label, max_hops, rendezvous_location
                ),
                serde_json::to_value(&outcome).unwrap_or_default(),
            );
            bites.push(outcome);
        }

        Ok(bites)
    }

    /// Asynchronously pushes a `GameCommand` to all connected game WebSocket clients (DEV-1).
    /// Infers the authentic Skyrim BSA `voice_type` for flagship quest NPCs when
    /// `live_perception` has not yet reported `TESNPC::GetVoiceType()` or `voice_profile`
    /// only carries a generic placeholder (`mvp_male` / `mvp_female`).
    fn infer_skyrim_voice_type_from_name(name: &str) -> Option<&'static str> {
        let lower = name.to_ascii_lowercase();
        if lower.contains("ulfric") {
            Some("maleuniqueulfric")
        } else if lower.contains("galmar") {
            Some("maleuniquegalmar")
        } else if lower.contains("tullius") {
            Some("maleuniquetullius")
        } else if lower.contains("rikke") || lower.contains("aela") || lower.contains("adrianne") {
            Some("femalecommander")
        } else if lower.contains("delphine") {
            Some("femaleuniquedelphine")
        } else if lower.contains("esbern") {
            Some("maleuniqueesbern")
        } else if lower.contains("serana") {
            Some("dlc1seranavoice")
        } else if lower.contains("paarthurnax") {
            Some("cruniquepaarthurnax")
        } else if lower.contains("alduin") {
            Some("cruniquealduin")
        } else if lower.contains("hadvar") {
            Some("maleuniquehadvar")
        } else if lower.contains("neloth") {
            Some("dlc2maleuniqueneloth")
        } else if lower.contains("septimus") {
            Some("maleuniqueseptimus")
        } else if lower.contains("cicero") {
            Some("maleuniquecicero")
        } else if lower.contains("sheogorath") {
            Some("maleuniquesheogorath")
        } else if lower.contains("karliah") {
            Some("femaleuniquekarliah")
        } else if lower.contains("brynjolf") {
            Some("maleuniquebrynjolf")
        } else if lower.contains("arngeir") {
            Some("maleuniquearngeir")
        } else if lower.contains("mercer") {
            Some("maleuniquemercerfrey")
        } else if lower.contains("harkon") {
            Some("dlc1maleuniqueharkon")
        } else if lower.contains("miraak") {
            Some("dlc2maleuniquemiraak")
        } else if lower.contains("irileth") {
            Some("femaledarkelf")
        } else if lower.contains("lydia") || lower.contains("camilla") || lower.contains("arcadia") {
            Some("femaleeventoned")
        } else if lower.contains("balgruuf") || lower.contains("ralof") || lower.contains("alvor") || lower.contains("vilkas") {
            Some("malenord")
        } else if lower.contains("commander caius") || lower.contains("commander") {
            Some("malecommander")
        } else if lower.contains("guard") {
            Some("maleguard")
        } else {
            None
        }
    }

    async fn resolve_rvc_voice_type(
        &self,
        npc_id: &str,
        npc_name_hint: Option<&str>,
        voice_profile: Option<&domain::VoiceProfile>,
    ) -> String {
        let npc_id_owned = npc_id.to_string();
        if let Some(vt) = self
            .orchestrator
            .live_perception()
            .get_fresh(&npc_id_owned)
            .and_then(|o| o.voice_type)
            .filter(|s| !s.trim().is_empty())
        {
            return vt;
        }
        if let Some(name) = npc_name_hint
            && let Some(vt) = Self::infer_skyrim_voice_type_from_name(name)
        {
            return vt.to_string();
        }
        if let Ok(Some(head)) = self.kg.head().await
            && let Ok(Some(npc)) = self.kg.get_npc(&head, &npc_id_owned).await
        {
            if let Some(vt) = Self::infer_skyrim_voice_type_from_name(&npc.name) {
                return vt.to_string();
            }
            if let Some(vp) = npc.voice_profile.as_ref() {
                let vid = vp.voice_id.trim();
                if !vid.is_empty() && !vid.starts_with("mvp_") {
                    return vid.to_string();
                }
            }
            if npc.gender.to_ascii_lowercase().starts_with('f') {
                return "femalenord".to_string();
            }
        }
        if let Some(vp) = voice_profile {
            let vid = vp.voice_id.trim();
            if !vid.is_empty() && !vid.starts_with("mvp_") {
                return vid.to_string();
            }
            if vp.gender.to_ascii_lowercase().starts_with('f') {
                return "femalenord".to_string();
            }
        }
        "malenord".to_string()
    }

    /// Converts buffered `NpcSpeak` / `NpcSpeakAmbient` WAV files through the active
    /// `VoiceConverterPort` (RVC) when enabled. Idempotent (`*_rvc.wav` is skipped).
    pub async fn apply_rvc_to_speak_command(&self, cmd: &mut GameCommand) {
        if !self.voice_converter.is_enabled() {
            return;
        }
        let (npc_id, npc_name_hint, voice_profile, audio_path_slot) = match cmd {
            GameCommand::NpcSpeak {
                npc_id,
                voice_profile,
                audio_path,
                ..
            } => (npc_id.clone(), None, voice_profile.clone(), audio_path),
            GameCommand::NpcSpeakAmbient {
                npc_id,
                npc_name,
                voice_profile,
                audio_path,
                ..
            } => (
                npc_id.clone(),
                Some(npc_name.clone()),
                voice_profile.clone(),
                audio_path,
            ),
            _ => return,
        };
        let Some(orig_path) = audio_path_slot.clone() else {
            return;
        };
        if orig_path.ends_with("_rvc.wav") {
            return;
        }
        let Ok(wav_in) = tokio::fs::read(&orig_path).await else {
            return;
        };
        if wav_in.len() < 44 {
            return;
        }
        let voice_type = self
            .resolve_rvc_voice_type(&npc_id, npc_name_hint.as_deref(), voice_profile.as_ref())
            .await;
        let lang = self.language_tracker.effective().effective_code;
        match self
            .voice_converter
            .convert_wav(&npc_id, &voice_type, &lang, &wav_in)
            .await
        {
            Ok(wav_out) if wav_out.len() > 44 => {
                let out_path = if let Some(stem) = orig_path.strip_suffix(".wav") {
                    format!("{stem}_rvc.wav")
                } else {
                    format!("{orig_path}_rvc.wav")
                };
                if tokio::fs::write(&out_path, &wav_out).await.is_ok() {
                    tracing::info!(
                        npc_id = %npc_id,
                        voice_type = %voice_type,
                        lang = %lang,
                        in_bytes = wav_in.len(),
                        out_bytes = wav_out.len(),
                        out_path = %out_path,
                        "Applied RVC voice conversion to buffered NPC WAV"
                    );
                    *audio_path_slot = Some(out_path);
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    npc_id = %npc_id,
                    voice_type = %voice_type,
                    error = %e,
                    "Buffered RVC WAV conversion failed; keeping original WAV"
                );
            }
        }
    }

    pub async fn push_game_command(&self, mut cmd: GameCommand) -> usize {
        self.apply_rvc_to_speak_command(&mut cmd).await;
        match &mut cmd {
            GameCommand::NpcSpeak {
                npc_id,
                listener_npc_id,
                ..
            } => {
                *npc_id = self.resolve_outbound_ref_id(npc_id);
                if let Some(lid) = listener_npc_id {
                    *lid = self.resolve_outbound_ref_id(lid);
                }
            }
            GameCommand::NpcSpeakAmbient { npc_id, .. }
            | GameCommand::LookAt { npc_id, .. } => {
                *npc_id = self.resolve_outbound_ref_id(npc_id);
            }
            GameCommand::ApproachActor {
                npc_id,
                target_actor_id,
                ..
            } => {
                *npc_id = self.resolve_outbound_ref_id(npc_id);
                if target_actor_id != "player" {
                    *target_actor_id = self.resolve_outbound_ref_id(target_actor_id);
                }
            }
            GameCommand::FleeFromActor {
                npc_id,
                threat_actor_id,
                ..
            } => {
                *npc_id = self.resolve_outbound_ref_id(npc_id);
                if threat_actor_id != "player" {
                    *threat_actor_id = self.resolve_outbound_ref_id(threat_actor_id);
                }
            }
            _ => {}
        }
        let gt = self.current_game_time();
        let cmd_json = serde_json::to_value(&cmd).unwrap_or_default();
        let corr_id = cmd_json
            .pointer("/payload/request_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let cmd_type = cmd_json
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("command");
        let head_commit = self.kg.head().await.ok().flatten();
        let _ = self
            .session_audit
            .append(NewAuditRecord {
                game_time_hours: gt,
                commit_id: head_commit,
                correlation_id: corr_id,
                stream_kind: AuditStreamKind::GameCommand,
                source: "sidecar".into(),
                summary: format!("GameCommand::{cmd_type}"),
                raw_json: cmd_json.to_string(),
            })
            .await;
        let env = Envelope::new(gt, cmd.clone());
        let receivers = self.outbound_cmd_tx.send(env).unwrap_or(0);
        match &cmd {
            GameCommand::NpcSpeak {
                npc_id,
                audio_path: Some(path),
                duration_ms,
                ..
            } => {
                self.debug_cb
                    .emit(
                        "audio:spatial_command_dispatched",
                        serde_json::json!({
                            "command_type": "npc_speak",
                            "npc_id": npc_id,
                            "audio_path": path,
                            "spatial_3d": true,
                            "duration_ms": duration_ms,
                            "receivers": receivers,
                        }),
                    )
                    .await;
            }
            GameCommand::NpcSpeakAmbient {
                npc_id,
                audio_path: Some(path),
                spatial_3d,
                duration_ms,
                ..
            } => {
                self.debug_cb
                    .emit(
                        "audio:spatial_command_dispatched",
                        serde_json::json!({
                            "command_type": "npc_speak_ambient",
                            "npc_id": npc_id,
                            "audio_path": path,
                            "spatial_3d": spatial_3d,
                            "duration_ms": duration_ms,
                            "receivers": receivers,
                        }),
                    )
                    .await;
            }
            _ => {}
        }
        self.debug_cb
            .emit(
                "game:command_pushed",
                serde_json::json!({
                    "receivers": receivers,
                    "command": cmd,
                }),
            )
            .await;
        receivers
    }

    /// M15-1 (journal#308, journal#318, journal#319): Returns `true` for high-signal categories
    /// that deserve a slot in Skyrim's slow native top-left `ShowHUDMessage` banner queue.
    /// Routine categories (`saw`, `heard`, `life`, `rumor`) are filtered out of Skyrim's HUD
    /// while still streaming 100% unfiltered to SSE (`GET /api/events/stream`) & Android Companion App.
    pub fn is_high_signal_hud_category(category: &str) -> bool {
        matches!(
            category.to_ascii_lowercase().as_str(),
            "death"
                | "assault"
                | "crime"
                | "world"
                | "consequence"
                | "scenario"
                | "skirmish"
                | "courier"
                | "worldview"
                | "ambient"
                | "relationship"
                | "memory"
                | "trigger"
                | "banter"
        )
    }

    /// M26-2 (fixes journal#514): Returns true only when an event ID represents a direct
    /// player-caused deed (combat hit, crime, death, dialogue/quest action), NOT background
    /// WorldSim / ConsequenceDirector / offline simulation events.
    pub fn is_player_caused_event_id(event_id: &str) -> bool {
        let lower = event_id.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return false;
        }
        const BACKGROUND_PREFIXES: &[&str] = &[
            "wsim_", "conseq_", "scen_", "sim_", "offline_", "world_", "cascade_",
        ];
        !BACKGROUND_PREFIXES.iter().any(|p| lower.starts_with(p))
    }

    /// M26-2 (fixes journal#515): Suppresses abstract, contextless metric notifications
    /// (e.g. "уровень угрозы повышен" / "threat level increased") from the player's HUD.
    fn is_abstract_metric_spam(summary: &str) -> bool {
        let lower = summary.to_lowercase();
        lower.contains("уровень угрозы")
            || lower.contains("уровень опасности")
            || lower.contains("threat level")
            || lower.contains("unrest level")
    }

    /// Streams a live AI-layer observability entry to the unfiltered SSE/journal feed AND
    /// routes high-signal events to Skyrim's native top-left HUD (M12-1, M15-1, journal#308).
    pub async fn push_overlay_event(
        &self,
        category: &str,
        npc_name: impl Into<String>,
        summary: impl Into<String>,
        detail: impl Into<String>,
        game_time_hours: f64,
    ) -> usize {
        self.push_overlay_event_with_hud(category, npc_name, summary, detail, game_time_hours, None)
            .await
    }

    /// Variant of `push_overlay_event` allowing explicit `hud_routed` gating (M26-2, journal#514).
    pub async fn push_overlay_event_with_hud(
        &self,
        category: &str,
        npc_name: impl Into<String>,
        summary: impl Into<String>,
        detail: impl Into<String>,
        game_time_hours: f64,
        hud_override: Option<bool>,
    ) -> usize {
        let npc_name = npc_name.into();
        let summary = summary.into();
        let detail = detail.into();
        let hud_routed = match hud_override {
            Some(explicit) => explicit,
            None => Self::is_high_signal_hud_category(category),
        } && !Self::is_abstract_metric_spam(&summary);

        // Always record 100% unfiltered events into the live journal & SSE stream
        // for the Web Dashboard and Samsung S26 Ultra Android Companion App (journal#308).
        let journal_kind = format!("overlay_{}", category.to_ascii_lowercase());
        self.record_journal(
            None,
            &journal_kind,
            format!("[{}] {}: {}", category.to_ascii_uppercase(), npc_name, summary),
            serde_json::json!({
                "category": category,
                "npc_name": npc_name,
                "summary": summary,
                "detail": detail,
                "game_time_hours": game_time_hours,
                "hud_routed": hud_routed,
            }),
        );

        let receivers = if hud_routed {
            let cmd = GameCommand::DebugOverlayEvent {
                category: category.to_string(),
                npc_name: npc_name.clone(),
                summary: summary.clone(),
                detail: detail.clone(),
                game_time_hours,
            };
            let env = Envelope::new(game_time_hours, cmd);
            self.outbound_cmd_tx.send(env).unwrap_or(0)
        } else {
            0
        };
        self.debug_cb
            .emit(
                "overlay:event_emitted",
                serde_json::json!({
                    "category": category,
                    "npc_name": npc_name,
                    "summary": summary,
                    "detail": detail,
                    "game_time_hours": game_time_hours,
                    "hud_routed": hud_routed,
                    "receivers": receivers,
                }),
            )
            .await;
        receivers
    }

    /// M13B-1: Resolves an actor/witness FormID (`"0x0001A66A"`, `"player"`, etc.) to a
    /// human-readable display name (`"Amren"`, `"Whiterun Guard #00F7"`, `"Player"`).
    pub async fn resolve_actor_display_name(&self, commit_id: &str, actor_id: &str) -> String {
        if actor_id.eq_ignore_ascii_case("player") {
            return "Player".to_string();
        }
        if actor_id.eq_ignore_ascii_case("unknown") {
            return "unknown attacker".to_string();
        }
        let lookup_id = self.resolve_cached_canonical_id(actor_id);
        if let Some(obs) = self
            .orchestrator
            .live_perception()
            .get_fresh(&lookup_id)
        {
            if !obs.npc_name.trim().is_empty() {
                return Self::disambiguate_npc_display_name(&obs.npc_name, &lookup_id, false);
            }
        }
        if let Some(npc) = self.world_pack.npcs.iter().find(|n| n.id == lookup_id) {
            return Self::disambiguate_npc_display_name(&npc.name, &lookup_id, false);
        }
        if let Ok(Some(npc)) = self
            .kg
            .get_npc(&commit_id.to_string(), &lookup_id)
            .await
        {
            return Self::disambiguate_npc_display_name(&npc.name, &lookup_id, false);
        }
        actor_id.to_string()
    }

    /// M13B-1: Formats up to 3 witness names (`"Amren, Whiterun Guard #00F7 (+2)"`).
    async fn format_witness_list(&self, commit_id: &str, witness_ids: &[String]) -> String {
        let mut names = Vec::new();
        for wid in witness_ids.iter().take(3) {
            let name = self.resolve_actor_display_name(commit_id, wid).await;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if witness_ids.len() > 3 {
            format!("{} (+{})", names.join(", "), witness_ids.len() - 3)
        } else {
            names.join(", ")
        }
    }

    pub fn current_game_time(&self) -> f64 {
        *self.current_game_time.lock().unwrap()
    }

    fn bump_game_time(&self, t: f64) {
        if let Ok(mut cur) = self.current_game_time.lock()
            && t > *cur
        {
            *cur = t;
        }
        if self.last_rumor_cron_day.load(Ordering::SeqCst) < 0 && t > 0.0 {
            let _ = self.last_rumor_cron_day.compare_exchange(-1, domain::game_day_index(t), Ordering::SeqCst, Ordering::SeqCst);
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<SessionJournalEntry> {
        self.events_tx.subscribe()
    }

    pub fn subscribe_outbound_commands(&self) -> broadcast::Receiver<Envelope<GameCommand>> {
        self.outbound_cmd_tx.subscribe()
    }

    /// M35-3 (journal#647): Returns the Public / Crowd Channel snapshot (nearby NPCs in earshot + shared messages).
    pub fn public_channel_snapshot(&self) -> PublicChannelSnapshot {
        let circle = self.select_economy_circle();
        let location_id = circle
            .first()
            .map(|c| c.location_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "skyrim".to_string());
        let nearby_names: Vec<String> = circle.iter().map(|c| c.npc_name.clone()).collect();
        let messages = self
            .public_chat_messages
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        PublicChannelSnapshot {
            location_id,
            nearby_count: nearby_names.len(),
            nearby_names,
            messages,
        }
    }

    /// M35-3 (journal#647): Broadcasts a player's Public / Crowd Channel utterance to the closest
    /// 1-2 living NPCs in hearing range, synthesizing serialized 3D spatial replies (`NpcSpeakAmbient`)
    /// and streaming `dialogue_public_message` over SSE.
    pub async fn handle_public_crowd_utterance(
        &self,
        text: &str,
        mode_label: &str,
    ) -> DomainResult<(PublicChannelSnapshot, Vec<(String, String, String, Option<String>)>)> {
        let trimmed = text.trim();
        let gt = self.current_game_time();
        let head = self.ensure_head(gt).await?;
        let now_utc = Utc::now().to_rfc3339();
        let player_name = self
            .active_player_name
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| "Player".into());

        let circle = self.select_economy_circle();
        let location_id = circle
            .first()
            .map(|c| c.location_id.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "whiterun".to_string());

        let player_bubble = ChatBubble {
            id: format!("pub_{}", &Uuid::new_v4().simple().to_string()[..10]),
            sender: "player".into(),
            sender_name: player_name,
            text: trimmed.to_string(),
            mode: format!("public_{mode_label}"),
            audio_path: None,
            timestamp_utc: now_utc,
            game_time_hours: gt,
        };
        if let Ok(mut msgs) = self.public_chat_messages.lock() {
            msgs.push(player_bubble.clone());
            if msgs.len() > 60 {
                let excess = msgs.len() - 60;
                msgs.drain(0..excess);
            }
        }

        let (responders, _directly_addressed) =
            Self::rank_addressed_public_responders(circle, trimmed);
        let nearby_names: Vec<String> = responders.iter().map(|c| c.npc_name.clone()).collect();
        let mut replies = Vec::new();
        let mode = if mode_label.eq_ignore_ascii_case("speech") {
            domain::InputMode::Speech
        } else {
            domain::InputMode::Speech
        };

        for cand in &responders {
            let scene = domain::SceneContext {
                location_id: cand.location_id.clone(),
                weather: None,
                game_time_hours: gt,
                player_activity: Some("speaking nearby".into()),
                npc_activity: None,
                nearby_npcs: nearby_names.clone(),
                nearby_items: vec![],
            };
            let crowd_prompt = format!("[Nearby speech]: {trimmed}");
            if let Ok(outcome) = self
                .orchestrator
                .handle_player_input(&head, &cand.npc_id, &crowd_prompt, mode, &scene)
                .await
            {
                let reply_text = outcome.reply_text.trim().to_string();
                if reply_text.is_empty() {
                    continue;
                }
                let (audio_path, duration_ms, voice_profile) = outcome
                    .commands
                    .iter()
                    .find_map(|cmd| match cmd {
                        GameCommand::NpcSpeak {
                            audio_path,
                            duration_ms,
                            voice_profile,
                            ..
                        } => Some((audio_path.clone(), *duration_ms, voice_profile.clone())),
                        _ => None,
                    })
                    .unwrap_or((None, 2000, None));
                let _ = self
                    .push_game_command(GameCommand::NpcSpeakAmbient {
                        request_id: format!("req_pub_{}", &Uuid::new_v4().simple().to_string()[..8]),
                        npc_id: cand.npc_id.clone(),
                        npc_name: cand.npc_name.clone(),
                        text: reply_text.clone(),
                        voice_profile,
                        audio_path: audio_path.clone(),
                        duration_ms,
                        spatial_3d: true,
                        listener_npc_id: None,
                    })
                    .await;
                // M50-4 / M51-3 + M54-2 fix: Execute action pipelines AND forward ALL side-effecting
                // world commands (TransferCurrency, RequestPlayerConsent, BindNativeQuestSlot,
                // ShowToast, ExecuteWorldAction, etc.) produced by ActionDecision in public/PTT chat!
                for cmd in &outcome.commands {
                    match cmd {
                        GameCommand::NpcSpeak { .. } | GameCommand::NpcSpeakAmbient { .. } => {
                            // Already forwarded above as NpcSpeakAmbient.
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_EXECUTE_ACTION_PIPELINE => {
                            if let Ok(plan) = domain::parse_action_graph_plan(action_npc_id, args, 0)
                            {
                                self.dispatch_action_pipeline(plan, &cand.location_id).await;
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_VERIFY_CLAIM_WITH_NPC => {
                            if let Some(vreq) = domain::parse_social_verification_request(args) {
                                let plan = domain::lower_social_verification_to_plan(
                                    action_npc_id,
                                    &vreq,
                                    0,
                                );
                                self.dispatch_action_pipeline(plan, &cand.location_id).await;
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_OFFER_DYNAMIC_QUEST => {
                            let _ = self.handle_offer_dynamic_quest(action_npc_id, args).await;
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_SPREAD_WORD
                            || tool_name == domain::TOOL_SEED_RUMOR =>
                        {
                            let _ = self
                                .handle_seed_rumor(action_npc_id, &cand.location_id, args)
                                .await;
                        }
                        other => {
                            let _ = self.push_game_command(other.clone()).await;
                        }
                    }
                }
                let npc_bubble = ChatBubble {
                    id: format!("pub_{}", &Uuid::new_v4().simple().to_string()[..10]),
                    sender: "npc".into(),
                    sender_name: cand.npc_name.clone(),
                    text: reply_text.clone(),
                    mode: "public_reply".into(),
                    audio_path: audio_path.clone(),
                    timestamp_utc: Utc::now().to_rfc3339(),
                    game_time_hours: gt,
                };
                if let Ok(mut msgs) = self.public_chat_messages.lock() {
                    msgs.push(npc_bubble);
                    if msgs.len() > 60 {
                        let excess = msgs.len() - 60;
                        msgs.drain(0..excess);
                    }
                }
                replies.push((cand.npc_id.clone(), cand.npc_name.clone(), reply_text, audio_path));
            }
        }

        let snap = self.public_channel_snapshot();
        self.record_journal(
            None,
            "dialogue_public_message",
            format!(
                "Public [{location_id}]: \"{trimmed}\" -> {} NPC reply(ies)",
                replies.len()
            ),
            serde_json::json!({
                "location_id": location_id,
                "player_text": trimmed,
                "replies_count": replies.len(),
                "public_channel": snap,
            }),
        );
        self.debug_cb
            .emit(
                "dialogue:public_broadcast",
                serde_json::json!({
                    "location_id": location_id,
                    "player_text": trimmed,
                    "responders": nearby_names,
                    "replies_count": replies.len(),
                }),
            )
            .await;

        Ok((snap, replies))
    }

    /// Returns the currently active (or last opened) mobile dialogue session (M28-2 / journal#566).
    pub fn active_dialogue(&self) -> Option<ActiveDialogueSession> {
        self.active_dialogue.lock().ok().and_then(|g| g.clone())
    }

    /// M50-3 (journal#884, #888): Validates any active 1-on-1 dialogue session against the
    /// player's current cell and fresh live perception. If the player walked >15m away or
    /// fast-traveled to another location (e.g., stale Delphine in Riverwood while standing
    /// before Balgruuf in Whiterun), auto-closes the stale session and emits
    /// `dialogue:stale_session_cleared`, falling through cleanly to public crowd routing.
    pub async fn validated_active_dialogue(&self) -> Option<ActiveDialogueSession> {
        let sess = self.active_dialogue().filter(|s| s.active)?;
        let circle = self.select_economy_circle();
        if !circle.is_empty() {
            let current_loc = circle[0].location_id.as_str();
            let same_loc = sess.location_id.is_empty()
                || current_loc.is_empty()
                || sess.location_id.eq_ignore_ascii_case(current_loc);
            let matching_nearby = circle.iter().find(|c| {
                c.npc_id.eq_ignore_ascii_case(&sess.npc_id)
                    || (!sess.npc_name.is_empty()
                        && c.npc_name.eq_ignore_ascii_case(&sess.npc_name))
            });
            let too_far_or_missing = match matching_nearby {
                Some(c) => c.distance_meters > 15.0,
                None => true,
            };
            if !same_loc || too_far_or_missing {
                let reason = if !same_loc {
                    format!(
                        "location_changed ({} -> {})",
                        sess.location_id, current_loc
                    )
                } else {
                    "npc_absent_or_beyond_15m".to_string()
                };
                self.close_active_dialogue(Some(&sess.npc_id), self.current_game_time());
                self.debug_cb
                    .emit(
                        "dialogue:stale_session_cleared",
                        serde_json::json!({
                            "stale_npc_id": sess.npc_id,
                            "stale_npc_name": sess.npc_name,
                            "stale_location": sess.location_id,
                            "current_location": current_loc,
                            "reason": reason,
                        }),
                    )
                    .await;
                return None;
            }
        }
        Some(sess)
    }

    /// M50-3 (journal#884, #888, #890): Ranks nearby NPCs for a Public / Crowd utterance.
    /// When the player directly addresses a specific nearby NPC by name or title (e.g.
    /// "Ярл", "Балгруф", "Герда", "Дельфина"), returns ONLY that single best-matching NPC
    /// (`max_responders = 1`) to prevent multi-NPC chorus replies. Otherwise returns up to 2
    /// closest NPCs.
    pub fn rank_addressed_public_responders(
        circle: Vec<EconomyCircleNpc>,
        utterance: &str,
    ) -> (Vec<EconomyCircleNpc>, bool) {
        let lower = utterance.to_lowercase();
        let mut matched: Vec<EconomyCircleNpc> = Vec::new();

        let addresses_jarl = lower.contains("ярл") || lower.contains("jarl");
        let addresses_general = lower.contains("генерал") || lower.contains("general");
        let addresses_legate = lower.contains("легат") || lower.contains("legate");
        let addresses_guard = lower.contains("страж") || lower.contains("guard");

        for cand in &circle {
            let name_lower = cand.npc_name.to_lowercase();
            let lower_phonetic = Self::normalize_phonetic_latin(&lower);
            let name_phonetic = Self::normalize_phonetic_latin(&name_lower);
            let direct_name_hit = (!name_lower.is_empty() && lower.contains(&name_lower))
                || name_lower
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|tok| tok.chars().count() >= 4)
                    .any(|tok| {
                        let stem: String = tok
                            .chars()
                            .take(tok.chars().count().saturating_sub(1).max(4))
                            .collect();
                        lower.contains(tok) || (stem.chars().count() >= 4 && lower.contains(&stem))
                    })
                || name_phonetic
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|tok| tok.len() >= 4)
                    .any(|tok| {
                        let stem = &tok[..tok.len().saturating_sub(1).max(4)];
                        lower_phonetic.contains(tok)
                            || (stem.len() >= 4 && lower_phonetic.contains(stem))
                    });
            let title_hit = (addresses_jarl
                && (name_lower.contains("ярл")
                    || name_lower.contains("jarl")
                    || name_lower.contains("балгруф")
                    || name_lower.contains("balgruuf")
                    || name_lower.contains("ульфрик")
                    || name_lower.contains("ulfric")
                    || name_lower.contains("элисиф")
                    || name_lower.contains("elisif")))
                || (addresses_general
                    && (name_lower.contains("туллий")
                        || name_lower.contains("тулий")
                        || name_lower.contains("tullius")))
                || (addresses_legate
                    && (name_lower.contains("рикке") || name_lower.contains("rikke")))
                || (addresses_guard
                    && (name_lower.contains("guard") || name_lower.contains("страж")));

            if direct_name_hit || title_hit {
                matched.push(cand.clone());
            }
        }

        if !matched.is_empty() {
            matched.sort_by(|a, b| {
                a.distance_meters
                    .partial_cmp(&b.distance_meters)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            return (matched.into_iter().take(1).collect(), true);
        }

        (circle.into_iter().take(2).collect(), false)
    }

    /// Phonetic Cyrillic-to-Latin normalizer (also collapses doubled letters, `ph->f`, `k->c`, `y->i`)
    /// so Russian LLM/player queries like `"Балгруф"`, `"Герда"`, `"Ульфрик"`, `"Дельфина"`
    /// cleanly match English game display names (`"Balgruuf the Greater"`, `"Gerda"`, `"Ulfric Stormcloak"`).
    fn normalize_phonetic_latin(input: &str) -> String {
        let mut raw = String::with_capacity(input.len());
        for ch in input.to_lowercase().chars() {
            match ch {
                'а' => raw.push('a'),
                'б' => raw.push('b'),
                'в' => raw.push('v'),
                'г' => raw.push('g'),
                'д' => raw.push('d'),
                'е' | 'ё' | 'э' => raw.push('e'),
                'ж' => raw.push_str("zh"),
                'з' => raw.push('z'),
                'и' | 'й' | 'ы' => raw.push('i'),
                'к' => raw.push('c'),
                'л' => raw.push('l'),
                'м' => raw.push('m'),
                'н' => raw.push('n'),
                'о' => raw.push('o'),
                'п' => raw.push('p'),
                'р' => raw.push('r'),
                'с' => raw.push('s'),
                'т' => raw.push('t'),
                'у' => raw.push('u'),
                'ф' => raw.push('f'),
                'х' => raw.push('h'),
                'ц' => raw.push_str("ts"),
                'ч' => raw.push_str("ch"),
                'ш' | 'щ' => raw.push_str("sh"),
                'ю' => raw.push_str("yu"),
                'я' => raw.push_str("ya"),
                'ъ' | 'ь' => {}
                'k' => raw.push('c'),
                'y' => raw.push('i'),
                other => raw.push(other),
            }
        }
        let raw = raw.replace("ph", "f").replace("th", "t");
        let mut collapsed = String::with_capacity(raw.len());
        let mut prev: Option<char> = None;
        for ch in raw.chars() {
            if prev == Some(ch) && ch.is_ascii_alphabetic() {
                continue;
            }
            collapsed.push(ch);
            prev = Some(ch);
        }
        collapsed
    }

    /// M50-4 (journal#891, #892, #893): Resolves a target NPC for `verify_claim_with_npc`
    /// by checking ALL fresh live nearby NPCs first (not just the top-5 economy circle, so a
    /// Jarl 20m away in Dragonsreach is never dropped when 5 guards/servants are closer),
    /// matching live RefID, BaseFormID, name, stem, or title; then falling back to the seeded
    /// WorldPack NPC list (preferring the asker's current location for titles like "Jarl"/"Ярл").
    pub async fn resolve_verification_target_npc(
        &self,
        query: &str,
        asker_id: &str,
    ) -> Option<(String, String)> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        let live_fresh = self.orchestrator.live_perception().list_fresh();
        let asker_location = live_fresh
            .iter()
            .find(|obs| obs.npc_id.eq_ignore_ascii_case(asker_id))
            .map(|obs| obs.location_id.to_lowercase());
        // Direct RefID or BaseFormID hit across ALL fresh live NPCs
        if let Some(hit) = live_fresh.iter().find(|obs| {
            !obs.npc_id.eq_ignore_ascii_case(asker_id)
                && (obs.npc_id.eq_ignore_ascii_case(&q)
                    || obs
                        .base_form_id
                        .as_deref()
                        .is_some_and(|b| b.eq_ignore_ascii_case(&q)))
        }) {
            return Some((hit.npc_id.clone(), hit.npc_name.clone()));
        }
        let mut live_candidates: Vec<EconomyCircleNpc> = live_fresh
            .iter()
            .filter(|obs| !obs.npc_id.eq_ignore_ascii_case(asker_id))
            .map(|obs| EconomyCircleNpc {
                npc_id: obs.npc_id.clone(),
                npc_name: obs.npc_name.clone(),
                location_id: obs.location_id.clone(),
                distance_meters: obs.distance_to_player_meters,
            })
            .collect();
        live_candidates.sort_by(|a, b| {
            a.distance_meters
                .partial_cmp(&b.distance_meters)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let (ranked, matched) = Self::rank_addressed_public_responders(live_candidates, &q);
        if matched && let Some(best) = ranked.first() {
            return Some((best.npc_id.clone(), best.npc_name.clone()));
        }
        // Fallback: search seeded WorldPack NPCs (including phonetic Cyrillic <-> Latin token
        // matching and title queries like "ярл"/"jarl", preferring the asker's location).
        let q_phon = Self::normalize_phonetic_latin(&q);
        let q_asks_jarl = q.contains("ярл") || q.contains("jarl");
        let mut best_wp: Option<(u8, String, String)> = None;
        for npc in &self.world_pack.npcs {
            if npc.id.eq_ignore_ascii_case(asker_id) || npc.is_dead {
                continue;
            }
            let nlow = npc.name.to_lowercase();
            let n_phon = Self::normalize_phonetic_latin(&nlow);
            let phon_hit = n_phon
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|tok| tok.len() >= 4)
                .any(|tok| {
                    let stem = &tok[..tok.len().saturating_sub(1).max(4)];
                    q_phon.contains(tok) || (stem.len() >= 4 && q_phon.contains(stem))
                });
            let title_hit = q_asks_jarl
                && (nlow.contains("jarl")
                    || nlow.contains("ярл")
                    || npc.traits.iter().any(|t| t.eq_ignore_ascii_case("jarl")));
            if npc.id.eq_ignore_ascii_case(&q)
                || nlow.contains(&q)
                || q.contains(&nlow)
                || phon_hit
                || title_hit
            {
                let same_loc = asker_location
                    .as_deref()
                    .is_some_and(|loc| npc.current_location.eq_ignore_ascii_case(loc));
                let score = if same_loc { 2 } else { 1 };
                if best_wp.as_ref().is_none_or(|(s, _, _)| score > *s) {
                    best_wp = Some((score, npc.id.clone(), npc.name.clone()));
                }
            }
        }
        if let Some((_, wp_id, wp_name)) = best_wp {
            // If that WorldPack NPC is currently loaded in live_perception under a live RefID,
            // return its live RefID rather than BaseFormID.
            if let Some(live) = live_fresh.iter().find(|obs| {
                obs.npc_id.eq_ignore_ascii_case(&wp_id)
                    || obs
                        .base_form_id
                        .as_deref()
                        .is_some_and(|b| b.eq_ignore_ascii_case(&wp_id))
                    || obs.npc_name.eq_ignore_ascii_case(&wp_name)
            }) {
                return Some((live.npc_id.clone(), live.npc_name.clone()));
            }
            return Some((wp_id, wp_name));
        }
        None
    }

    /// M50-4 (journal#891, #892, #893): Executes the game-agnostic social claim verification
    /// behavioral primitive: dispatches `GameCommand::ApproachActor` so `asker_id` physically
    /// walks over to `target`, runs the 3-turn ACL-scoped verification dialogue, plays all
    /// spoken lines via serialized 3D spatial voice + RVC, and dispatches any follow-up commands.
    pub async fn execute_social_claim_verification(
        &self,
        asker_id: &str,
        req: &domain::SocialVerificationRequest,
        location_id: &str,
    ) -> DomainResult<domain::SocialVerificationOutcome> {
        let gt = self.current_game_time();
        let head = self.ensure_head(gt).await?;
        let (target_id, _target_name) = self
            .resolve_verification_target_npc(&req.target_npc, asker_id)
            .await
            .ok_or_else(|| {
                DomainError::EntityNotFound(format!(
                    "verification_target_not_found: {}",
                    req.target_npc
                ))
            })?;

        let approach_req_id = format!("req_approach_{}", &Uuid::new_v4().simple().to_string()[..8]);
        let _ = self
            .push_game_command(GameCommand::ApproachActor {
                request_id: approach_req_id,
                npc_id: asker_id.to_string(),
                target_actor_id: target_id.clone(),
                walk_speed: 1.0,
                stop_distance_m: 1.8,
                pace: "run".to_string(),
            })
            .await;

        let witnesses: Vec<String> = self
            .select_economy_circle()
            .into_iter()
            .map(|c| c.npc_id)
            .collect();

        let outcome = self
            .orchestrator
            .handle_npc_verification_dialogue(
                &head,
                &asker_id.to_string(),
                &target_id,
                req,
                &location_id.to_string(),
                &witnesses,
                gt,
            )
            .await?;

        // Emit serialized 3D spatial spoken turns (apply_rvc_to_speak_command runs automatically inside push_game_command)
        for cmd in &outcome.spoken_commands {
            let _ = self.push_game_command(cmd.clone()).await;
        }
        for cmd in &outcome.target_commands {
            let _ = self.push_game_command(cmd.clone()).await;
        }

        tracing::info!(
            asker_id = %outcome.asker_id,
            asker_name = %outcome.asker_name,
            target_id = %outcome.target_id,
            target_name = %outcome.target_name,
            spoken_turns = outcome.spoken_commands.len(),
            target_tool_calls = outcome.target_tool_calls.len(),
            "Social claim verification completed"
        );

        self.push_overlay_event(
            "social",
            &outcome.asker_name,
            format!(
                "Verified '{}' with {} -> {}",
                outcome.claim_summary, outcome.target_name, outcome.target_reply_line
            ),
            "Portable Social Claim Verification Protocol",
            gt,
        )
        .await;

        Ok(outcome)
    }

    /// M51-3 (journal#909): Returns live & recent NPC behavioral action pipeline records.
    pub fn list_behavior_pipelines(&self) -> Vec<domain::ActionPlanExecutionRecord> {
        self.behavior_pipelines
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// M59-2 (journal#1033, #1038): Upserts a live or completed pipeline record into the
    /// in-memory ring buffer so Dashboard & Mobile App see step-by-step progress in real time.
    pub fn upsert_live_behavior_pipeline(&self, record: domain::ActionPlanExecutionRecord) {
        if let Ok(mut guard) = self.behavior_pipelines.lock() {
            if let Some(existing) = guard.iter_mut().find(|r| r.plan_id == record.plan_id) {
                *existing = record;
            } else {
                guard.push(record);
                if guard.len() > 50 {
                    let excess = guard.len() - 50;
                    guard.drain(0..excess);
                }
            }
        }
    }

    /// Returns true if any Action Graph pipeline is currently in `Running` state
    /// (used to suppress background radiant banter from colliding with ActionGraph audio, journal#1064).
    pub fn has_running_action_pipeline(&self) -> bool {
        self.behavior_pipelines
            .lock()
            .map(|g| g.iter().any(|r| r.status == domain::ActionPlanStatus::Running))
            .unwrap_or(false)
    }

    /// M59-2 (journal#1033, #1038): Returns persisted Action Graph pipelines (full plan + live record)
    /// from the durable store when configured, falling back to in-memory records.
    pub fn list_persisted_action_pipelines(
        &self,
        limit: usize,
    ) -> Vec<domain::PersistedActionPipeline> {
        if let Some(ref store) = self.pipeline_store
            && let Ok(rows) = store.list_action_pipelines(limit)
        {
            return rows;
        }
        Vec::new()
    }

    /// M59-2 (journal#1033, #1038): Resumes any `running` or `paused` Action Graph pipelines
    /// persisted in SQLite after a sidecar restart without repeating already-completed nodes.
    pub async fn resume_pending_pipelines(&self) -> usize {
        let Some(ref store) = self.pipeline_store else {
            return 0;
        };
        let resumable = match store.list_resumable_pipelines() {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(error = %err, "Failed to query resumable action pipelines");
                return 0;
            }
        };
        let mut resumed = 0usize;
        for persisted in resumable {
            let commit_id = persisted.commit_id.clone();
            let active_node = persisted.record.active_node_id.clone();
            let adapter = SidecarActionExecutionAdapter {
                runtime: self,
                location_id: persisted.location_id.clone(),
                plan: persisted.plan.clone(),
                commit_id,
                last_approached_target: Mutex::new(None),
                spawned_child_plans: Mutex::new(Vec::new()),
                pre_rendered_dialogues: Mutex::new(std::collections::HashMap::new()),
                live_metadata: Mutex::new(persisted.record.metadata.clone()),
            };
            self.debug_cb
                .emit(
                    "action_graph:pipeline_resumed",
                    serde_json::json!({
                        "plan_id": persisted.plan_id,
                        "actor_id": persisted.actor_id,
                        "resume_node_id": active_node,
                        "completed_steps_so_far": persisted.record.executed_nodes.len(),
                    }),
                )
                .await;
            let runner = domain::ActionGraphRunner::default();
            match runner
                .execute_from_checkpoint(&persisted.plan, &adapter, Some(persisted.record))
                .await
            {
                Ok(record) => {
                    self.upsert_live_behavior_pipeline(record);
                    resumed += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        plan_id = %persisted.plan_id,
                        error = %err,
                        "Failed to resume persisted ActionGraphPlan"
                    );
                }
            }
        }
        resumed
    }

    /// M51-3 / M59-2 (journal#909, #1033, #1038): Executes a validated game-agnostic `ActionGraphPlan`
    /// through `ActionGraphRunner` using `SidecarActionExecutionAdapter`, checkpointing every node step
    /// to durable SQLite (`pipeline_store`), updating `behavior_pipelines`, and pushing live overlay events.
    pub async fn execute_action_pipeline(
        &self,
        plan: domain::ActionGraphPlan,
        location_id: &str,
    ) -> DomainResult<domain::ActionPlanExecutionRecord> {
        let commit_id = self
            .ensure_head(self.current_game_time())
            .await
            .unwrap_or_else(|_| "head_uninitialized".to_string());
        let adapter = SidecarActionExecutionAdapter {
            runtime: self,
            location_id: location_id.to_string(),
            plan: plan.clone(),
            commit_id: commit_id.clone(),
            last_approached_target: Mutex::new(None),
            spawned_child_plans: Mutex::new(Vec::new()),
            pre_rendered_dialogues: Mutex::new(std::collections::HashMap::new()),
            live_metadata: Mutex::new(plan.metadata.clone()),
        };
        // Persist & broadcast an immediate `Running` checkpoint BEFORE node 1 starts so
        // Web & Android live SVG Action Graph views show every depth >= 0 segment in real time.
        let initial_record = domain::ActionPlanExecutionRecord {
            plan_id: plan.plan_id.clone(),
            root_plan_id: plan.root_plan_id.clone().or_else(|| Some(plan.plan_id.clone())),
            cascade_depth: plan.cascade_depth,
            actor_id: plan.actor_id.clone(),
            trigger_summary: plan.trigger_summary.clone(),
            status: domain::ActionPlanStatus::Running,
            active_node_id: Some(plan.entry_node_id.clone()),
            bound_variables: std::collections::HashMap::new(),
            executed_nodes: Vec::new(),
            last_outcome: None,
            next_responsible: plan.next_responsible.clone(),
            metadata: plan.metadata.clone(),
            started_at_ms: domain::current_wall_ms(),
            finished_at_ms: None,
        };
        domain::ActionExecutionPort::on_step_checkpoint(&adapter, &initial_record).await;
        // Acquire exclusive SKSE AI package lease for the duration of this Action Graph segment
        // so Skyrim's vanilla Sandbox / Workbench / Schedule packages cannot hijack the NPC mid-plan (journal#1050).
        let _ = self
            .push_game_command(domain::GameCommand::SetNpcAiLease {
                actor_id: plan.actor_id.clone(),
                active: true,
                ttl_seconds: 120,
                reason: format!("action_graph:{}", plan.plan_id),
            })
            .await;
        self.emit_watch_actors(
            &plan.plan_id,
            domain::WatchPhase::Acting,
            &plan.actor_id,
            None,
            plan.next_responsible
                .as_ref()
                .map(|nr| nr.entity_id.as_str()),
            true,
        )
        .await;

        let runner = domain::ActionGraphRunner::default();
        let run_result = runner.execute_from_checkpoint(&plan, &adapter, None).await;

        // Always release the SKSE AI package lease & clear watch when this actor's segment finishes or aborts
        // so vanilla Skyrim AI resumes cleanly.
        self.emit_watch_actors(
            &plan.plan_id,
            domain::WatchPhase::Clear,
            &plan.actor_id,
            None,
            None,
            false,
        )
        .await;
        let _ = self
            .push_game_command(domain::GameCommand::SetNpcAiLease {
                actor_id: plan.actor_id.clone(),
                active: false,
                ttl_seconds: 0,
                reason: format!("action_graph_done:{}", plan.plan_id),
            })
            .await;

        let mut record = run_result.map_err(|e| DomainError::ActionRejected(e.to_string()))?;
        let final_live_meta = adapter
            .live_metadata
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| plan.metadata.clone());
        record.metadata = final_live_meta.clone();
        if let Some(ref store) = self.pipeline_store {
            let _ = store.save_action_pipeline(&plan, &record, location_id, &commit_id);
        }

        self.upsert_live_behavior_pipeline(record.clone());
        tracing::info!(
            plan_id = %record.plan_id,
            actor_id = %record.actor_id,
            status = ?record.status,
            executed_nodes = record.executed_nodes.len(),
            "ActionGraphPlan execution finished"
        );
        self.push_overlay_event(
            "behavior",
            &record.actor_id,
            format!(
                "Pipeline '{}' ({:?}, {} step(s))",
                record.trigger_summary,
                record.status,
                record.executed_nodes.len()
            ),
            "Game-Agnostic ActionGraphRunner",
            self.current_game_time(),
        )
        .await;

        // M59-4 (journal#1048, #1049): Decentralized multi-agent Action Graph handoff!
        // 1. First run any direct child plans emitted during `TalkToNpc` (backward compatibility).
        let mut spawned_actors: std::collections::HashSet<String> = std::collections::HashSet::new();
        let child_plans = adapter
            .spawned_child_plans
            .lock()
            .ok()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        let root_plan_id = plan
            .root_plan_id
            .clone()
            .unwrap_or_else(|| plan.plan_id.clone());
        for mut child_plan in child_plans {
            child_plan.root_plan_id = Some(root_plan_id.clone());
            spawned_actors.insert(child_plan.actor_id.to_ascii_lowercase());
            tracing::info!(
                root_plan_id = %root_plan_id,
                parent_plan_id = %record.plan_id,
                child_plan_id = %child_plan.plan_id,
                child_actor_id = %child_plan.actor_id,
                cascade_depth = child_plan.cascade_depth,
                "Executing cascaded child ActionGraphPlan from TalkToNpc"
            );
            let _ = Box::pin(self.execute_action_pipeline(child_plan, location_id)).await;
        }

        // 2. Typed `next_responsible` handoff continuation (journal#1048, #1049):
        // When this segment completed and declared a typed `next_responsible: { entity_type: "npc", entity_id }`,
        // invoke that next NPC's own agent with ONLY its immediate predecessor neighbor context (INV-1)
        // and PASM contract enforcement so it appends its own segment to the shared `root_plan_id` graph.
        let next_depth = plan.cascade_depth.saturating_add(1);
        let any_step_succeeded = record.executed_nodes.iter().any(|n| n.ok);
        let game_disconnected = record
            .executed_nodes
            .iter()
            .any(|n| !n.ok && n.detail == "game_disconnected");
        if record.status == domain::ActionPlanStatus::Completed
            && any_step_succeeded
            && !game_disconnected
            && next_depth <= domain::DEFAULT_MAX_CASCADE_DEPTH
            && let Some(ref handoff) = plan.next_responsible
            && handoff.entity_type == domain::HandoffEntityType::Npc
        {
            if let Some((next_npc_id, next_npc_name)) = self
                .resolve_verification_target_npc(&handoff.entity_id, &plan.actor_id)
                .await
                && !spawned_actors.contains(&next_npc_id.to_ascii_lowercase())
            {
                if domain::is_handoff_ping_pong(
                    &plan.prior_graph_history,
                    &plan.actor_id,
                    &record.executed_nodes,
                    &next_npc_id,
                ) {
                    tracing::info!(
                        root_plan_id = %root_plan_id,
                        from_actor_id = %plan.actor_id,
                        blocked_next_id = %next_npc_id,
                        cascade_depth = next_depth,
                        "Blocked multi-agent handoff ping-pong loop; terminating graph cleanly"
                    );
                    self.debug_cb
                        .emit(
                            "action_graph:handoff_pingpong_blocked",
                            serde_json::json!({
                                "root_plan_id": root_plan_id,
                                "from_plan_id": plan.plan_id,
                                "from_actor_id": plan.actor_id,
                                "blocked_next_id": next_npc_id,
                                "blocked_next_name": next_npc_name,
                                "cascade_depth": next_depth,
                            }),
                        )
                        .await;
                    return Ok(record);
                }
                self.emit_watch_actors(
                    &plan.plan_id,
                    domain::WatchPhase::HandoffReady,
                    &plan.actor_id,
                    None,
                    Some(&next_npc_id),
                    true,
                )
                .await;
                // Acquire AI lease on the next responsible NPC immediately BEFORE the LLM handoff
                // planning call so vanilla patrol/door packages cannot walk them out of the cell (journal#1064).
                let _ = self
                    .push_game_command(domain::GameCommand::SetNpcAiLease {
                        actor_id: next_npc_id.clone(),
                        active: true,
                        ttl_seconds: 120,
                        reason: format!("handoff_planning:{}", plan.plan_id),
                    })
                    .await;
                let mut commit_id_now = self
                    .ensure_head(self.current_game_time())
                    .await
                    .unwrap_or_else(|_| "head_uninitialized".to_string());
                // Ensure dynamic NPCs (e.g. live Whiterun Guard RefIDs like 0x000D0FF5) exist in KG
                // so `plan_handoff_continuation` can load their profile & epistemic view cleanly!
                if matches!(self.kg.get_npc(&commit_id_now, &next_npc_id).await, Ok(None)) {
                    let dynamic_npc = domain::NpcProfile {
                        id: next_npc_id.clone(),
                        name: next_npc_name.clone(),
                        race: "Nord".into(),
                        gender: "Unknown".into(),
                        current_location: location_id.to_string(),
                        factions: vec![],
                        traits: vec!["dutiful".into(), "citizen".into()],
                        base_lore: format!("{next_npc_name}, an inhabitant of {location_id}."),
                        player_relationship: 0.0,
                        capabilities: vec![
                            "give_item".into(),
                            "drop_item".into(),
                            "give_currency".into(),
                            "request_currency".into(),
                            "look_at".into(),
                            "perceive_surroundings".into(),
                            "get_relationship".into(),
                            "adjust_relationship".into(),
                        ],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec!["carry out duties and respond to local events".into()],
                        values_and_taboos: vec![],
                        speech_style: "grounded, concise, in-character".into(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                        is_dead: false,
                        birthsign: None,
                        mood_score: 50,
                    };
                    if let Ok(new_head) = self
                        .kg
                        .append_commit(
                            &commit_id_now,
                            self.current_game_time(),
                            format!("Handoff discovered NPC {next_npc_name} ({next_npc_id})"),
                            None,
                            vec![domain::GraphDelta::UpsertNpc(dynamic_npc)],
                        )
                        .await
                    {
                        commit_id_now = new_head;
                    }
                }
                let from_actor_name = self
                    .resolve_actor_display_name(&commit_id_now, &plan.actor_id)
                    .await;
                let spoken_summary = record
                    .bound_variables
                    .get("$last_dialogue_summary")
                    .cloned()
                    .or_else(|| {
                        record
                            .executed_nodes
                            .iter()
                            .rev()
                            .find(|n| n.action_kind == "talk_to_npc")
                            .map(|n| n.detail.clone())
                    });
                let prev_segment = domain::PriorGraphSegment {
                    plan_id: plan.plan_id.clone(),
                    actor_id: plan.actor_id.clone(),
                    actor_name: from_actor_name.clone(),
                    trigger_summary: plan.trigger_summary.clone(),
                    executed_steps: record
                        .executed_nodes
                        .iter()
                        .map(|n| format!("{}({})", n.action_kind, if n.ok { "ok" } else { "fail" }))
                        .collect(),
                    spoken_summary: spoken_summary.clone(),
                };
                let handoff_msg = spoken_summary.clone().unwrap_or_else(|| {
                    format!(
                        "{} just approached you regarding: {}",
                        from_actor_name, plan.trigger_summary
                    )
                });
                self.debug_cb
                    .emit(
                        "action_graph:handoff_triggered",
                        serde_json::json!({
                            "root_plan_id": root_plan_id,
                            "from_plan_id": plan.plan_id,
                            "from_actor_id": plan.actor_id,
                            "from_actor_name": from_actor_name,
                            "to_entity_type": handoff.entity_type.as_str(),
                            "to_entity_id": handoff.entity_id,
                            "resolved_npc_id": next_npc_id,
                            "resolved_npc_name": next_npc_name,
                            "cascade_depth": next_depth,
                        }),
                    )
                    .await;
                let live_relative = self
                    .orchestrator
                    .live_perception()
                    .list_fresh_relative_to(&next_npc_id);
                let active_lang = self.orchestrator.language_tracker().effective().effective_code;
                let nearby_npcs: Vec<String> = live_relative
                    .iter()
                    .map(|(o, dist_m)| {
                        let disp = domain::spoken_npc_name_for_lang(&o.npc_name, &active_lang);
                        format!("{} (entity_id: {}, {:.1}m)", disp, o.npc_id, dist_m)
                    })
                    .collect();
                let nearby_items: Vec<String> = self
                    .orchestrator
                    .live_perception()
                    .get_fresh(&next_npc_id)
                    .map(|o| {
                        let mut sorted = o.nearby_items.clone();
                        sorted.sort_by(|a, b| {
                            let a_dyn = a.ref_id.to_ascii_lowercase().starts_with("0xff");
                            let b_dyn = b.ref_id.to_ascii_lowercase().starts_with("0xff");
                            b_dyn.cmp(&a_dyn).then_with(|| {
                                a.distance_meters
                                    .partial_cmp(&b.distance_meters)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                        });
                        sorted
                            .iter()
                            .take(16)
                            .map(|it| format!("{} (ref_id: {}, {:.1}m)", it.name, it.ref_id, it.distance_meters))
                            .collect()
                    })
                    .unwrap_or_default();
                let handoff_scene = domain::SceneContext {
                    location_id: location_id.to_string(),
                    weather: Some("Clear".to_string()),
                    game_time_hours: self.current_game_time(),
                    nearby_npcs,
                    nearby_items,
                    npc_activity: None,
                    player_activity: None,
                };
                let mut full_history = plan.prior_graph_history.clone();
                full_history.push(prev_segment);
                let from_auth_snap = self
                    .orchestrator
                    .live_perception()
                    .get_authority_snapshot(&plan.actor_id);
                let to_auth_snap = self
                    .orchestrator
                    .live_perception()
                    .get_authority_snapshot(&next_npc_id);
                let from_prof = self.kg.get_npc(&commit_id_now, &plan.actor_id).await.ok().flatten();
                let to_prof = self.kg.get_npc(&commit_id_now, &next_npc_id).await.ok().flatten();
                let incoming_auth = domain::resolve_social_authority(
                    &plan.actor_id,
                    &next_npc_id,
                    from_auth_snap.as_ref(),
                    to_auth_snap.as_ref(),
                    from_prof.as_ref(),
                    to_prof.as_ref(),
                );
                let handoff_result = self
                    .orchestrator
                    .plan_handoff_continuation(
                        &commit_id_now,
                        &next_npc_id,
                        &handoff_scene,
                        &root_plan_id,
                        next_depth,
                        &full_history,
                        &handoff_msg,
                        &final_live_meta,
                        handoff.expected_artifact.as_ref(),
                        Some(&incoming_auth),
                    )
                    .await;
                // Always clear the parent's HandoffReady watch before launching the child plan or exiting
                // so `NpcWatchManager` never leaks stale watches (journal#1079).
                self.emit_watch_actors(
                    &plan.plan_id,
                    domain::WatchPhase::Clear,
                    &plan.actor_id,
                    None,
                    None,
                    false,
                )
                .await;
                match handoff_result {
                    Ok(Some(mut next_plan)) => {
                        next_plan.prior_graph_history = full_history;
                        next_plan.metadata =
                            domain::merge_action_graph_metadata(&plan.metadata, &next_plan.metadata);
                        if !next_plan.metadata.is_null() {
                            let keys: Vec<String> = next_plan
                                .metadata
                                .as_object()
                                .map(|m| m.keys().cloned().collect())
                                .unwrap_or_default();
                            let json_len = serde_json::to_string(&next_plan.metadata)
                                .map(|s| s.len())
                                .unwrap_or(0);
                            self.debug_cb
                                .emit(
                                    "action_graph:metadata_propagated",
                                    serde_json::json!({
                                        "root_plan_id": root_plan_id,
                                        "from_actor_id": plan.actor_id,
                                        "to_actor_id": next_plan.actor_id,
                                        "keys": keys,
                                        "json_len": json_len,
                                    }),
                                )
                                .await;
                        }
                        tracing::info!(
                            root_plan_id = %root_plan_id,
                            parent_plan_id = %plan.plan_id,
                            next_plan_id = %next_plan.plan_id,
                            next_actor_id = %next_plan.actor_id,
                            cascade_depth = next_depth,
                            "Executing decentralized handoff continuation ActionGraphPlan"
                        );
                        let _ = Box::pin(self.execute_action_pipeline(next_plan, location_id)).await;
                    }
                    Ok(None) => {
                        let _ = self
                            .push_game_command(domain::GameCommand::SetNpcAiLease {
                                actor_id: next_npc_id.clone(),
                                active: false,
                                ttl_seconds: 0,
                                reason: format!("handoff_empty:{}", plan.plan_id),
                            })
                            .await;
                        tracing::info!(
                            root_plan_id = %root_plan_id,
                            next_npc_id = %next_npc_id,
                            "Handoff continuation produced no further pipeline steps"
                        );
                    }
                    Err(err) => {
                        let _ = self
                            .push_game_command(domain::GameCommand::SetNpcAiLease {
                                actor_id: next_npc_id.clone(),
                                active: false,
                                ttl_seconds: 0,
                                reason: format!("handoff_error:{}", plan.plan_id),
                            })
                            .await;
                        tracing::warn!(
                            root_plan_id = %root_plan_id,
                            next_npc_id = %next_npc_id,
                            error = %err,
                            "Failed to plan handoff continuation"
                        );
                    }
                }
            }
        }
        Ok(record)
    }

    /// M34-1 (journal#644): Returns true when the player is currently in an active 1-on-1 Skyrim
    /// dialogue so background LLM ticks pause and dedicate 100% GPU bandwidth to the player.
    pub fn is_player_in_active_dialogue(&self) -> bool {
        if self
            .player_utterances_in_flight
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
        {
            return true;
        }
        self.active_dialogue
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.active))
            .unwrap_or(false)
    }

    /// M34-1 (journal#644): Loads per-NPC chat bubbles from in-memory cache or hydrates them from
    /// durable `NpcConversationStore` (`data/npc_sessions.json`) so returning to any previously
    /// spoken-to NPC restores full Telegram-style chat history even across restarts.
    fn load_npc_chat_history(&self, npc_id: &str, npc_name: &str) -> Vec<ChatBubble> {
        if let Ok(map) = self.dialogue_histories.lock()
            && let Some(cached) = map.get(npc_id)
            && !cached.is_empty()
        {
            return cached.clone();
        }
        let mut hydrated = Vec::new();
        if let Some(thread) = self.orchestrator.npc_sessions().get_thread(npc_id) {
            let player_name = self
                .active_player_name
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "Player".into());
            for (idx, turn) in thread.turns.iter().enumerate() {
                match &turn.message {
                    domain::LlmMessage::User { content } => {
                        let text = content.trim();
                        if !text.is_empty() {
                            hydrated.push(ChatBubble {
                                id: format!("hist_{}_{}", npc_id, idx),
                                sender: "player".into(),
                                sender_name: player_name.clone(),
                                text: text.to_string(),
                                mode: "history".into(),
                                audio_path: None,
                                timestamp_utc: String::new(),
                                game_time_hours: turn.game_time_hours,
                            });
                        }
                    }
                    domain::LlmMessage::Assistant {
                        content: Some(content),
                        ..
                    } => {
                        let text = content.trim();
                        if !text.is_empty() {
                            hydrated.push(ChatBubble {
                                id: format!("hist_{}_{}", npc_id, idx),
                                sender: "npc".into(),
                                sender_name: npc_name.to_string(),
                                text: text.to_string(),
                                mode: "npc_reply".into(),
                                audio_path: None,
                                timestamp_utc: String::new(),
                                game_time_hours: turn.game_time_hours,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if hydrated.len() > 60 {
                let excess = hydrated.len() - 60;
                hydrated.drain(0..excess);
            }
            if !hydrated.is_empty()
                && let Ok(mut map) = self.dialogue_histories.lock()
            {
                map.insert(npc_id.to_string(), hydrated.clone());
            }
        }
        hydrated
    }

    /// Activates the Mobile Companion Telegram-style chat tab for an NPC when `E` dialogue opens in Skyrim.
    pub async fn open_active_dialogue(
        &self,
        npc_id: String,
        npc_name: String,
        location_id: String,
        game_time_hours: f64,
    ) -> ActiveDialogueSession {
        let restored_history = self.load_npc_chat_history(&npc_id, &npc_name);
        let session = {
            let mut guard = self.active_dialogue.lock().unwrap();
            match guard.as_mut() {
                Some(existing) if existing.npc_id == npc_id => {
                    existing.npc_name = npc_name.clone();
                    existing.location_id = location_id.clone();
                    existing.active = true;
                    if existing.messages.is_empty() && !restored_history.is_empty() {
                        existing.messages = restored_history;
                    }
                    existing.clone()
                }
                _ => {
                    let fresh = ActiveDialogueSession {
                        npc_id: npc_id.clone(),
                        npc_name: npc_name.clone(),
                        location_id: location_id.clone(),
                        opened_at_game_time: game_time_hours,
                        active: true,
                        messages: restored_history,
                    };
                    *guard = Some(fresh.clone());
                    fresh
                }
            }
        };
        let payload = serde_json::to_value(&session).unwrap_or_default();
        self.record_journal(
            None,
            "dialogue_opened",
            format!("Dialogue opened with {} ({})", session.npc_name, session.npc_id),
            payload.clone(),
        );
        self.debug_cb
            .emit(
                "dialogue:mobile_chat_activated",
                serde_json::json!({
                    "npc_id": session.npc_id,
                    "npc_name": session.npc_name,
                    "location_id": session.location_id,
                    "opened_at_game_time": session.opened_at_game_time,
                    "existing_messages": session.messages.len(),
                }),
            )
            .await;
        session
    }

    /// Marks the active dialogue session closed when Skyrim's DialogueMenu closes (keeps chat transcript visible).
    pub fn close_active_dialogue(&self, npc_id: Option<&str>, game_time_hours: f64) {
        let closed_session = {
            let mut guard = self.active_dialogue.lock().unwrap();
            if let Some(existing) = guard.as_mut() {
                if npc_id.is_none() || npc_id == Some(existing.npc_id.as_str()) {
                    existing.active = false;
                    Some(existing.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(session) = closed_session {
            self.record_journal(
                None,
                "dialogue_closed",
                format!("Dialogue closed with {} ({})", session.npc_name, session.npc_id),
                serde_json::json!({
                    "npc_id": session.npc_id,
                    "npc_name": session.npc_name,
                    "game_time_hours": game_time_hours,
                }),
            );
        }
    }

    /// Appends a player + NPC exchange to the active mobile chat session and streams `dialogue_message` over SSE.
    #[allow(clippy::too_many_arguments)]
    pub fn append_active_dialogue_turn(
        &self,
        npc_id: &str,
        npc_name: &str,
        location_id: &str,
        player_text: &str,
        mode_label: &str,
        npc_reply: &str,
        audio_path: Option<String>,
        game_time_hours: f64,
    ) -> ActiveDialogueSession {
        let now_utc = Utc::now().to_rfc3339();
        let player_bubble = ChatBubble {
            id: format!("msg_{}", &Uuid::new_v4().simple().to_string()[..10]),
            sender: "player".into(),
            sender_name: self
                .active_player_name
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "Player".into()),
            text: player_text.to_string(),
            mode: mode_label.to_string(),
            audio_path: None,
            timestamp_utc: now_utc.clone(),
            game_time_hours,
        };
        let npc_bubble = ChatBubble {
            id: format!("msg_{}", &Uuid::new_v4().simple().to_string()[..10]),
            sender: "npc".into(),
            sender_name: npc_name.to_string(),
            text: npc_reply.to_string(),
            mode: "npc_reply".into(),
            audio_path,
            timestamp_utc: now_utc,
            game_time_hours,
        };
        let cached_history = self
            .dialogue_histories
            .lock()
            .ok()
            .and_then(|m| m.get(npc_id).cloned())
            .unwrap_or_default();
        let session = {
            let mut guard = self.active_dialogue.lock().unwrap();
            let sess = match guard.as_mut() {
                Some(existing) if existing.npc_id == npc_id => {
                    existing.npc_name = npc_name.to_string();
                    existing.location_id = location_id.to_string();
                    existing.active = true;
                    existing
                }
                _ => {
                    *guard = Some(ActiveDialogueSession {
                        npc_id: npc_id.to_string(),
                        npc_name: npc_name.to_string(),
                        location_id: location_id.to_string(),
                        opened_at_game_time: game_time_hours,
                        active: true,
                        messages: cached_history,
                    });
                    guard.as_mut().unwrap()
                }
            };
            sess.messages.push(player_bubble.clone());
            sess.messages.push(npc_bubble.clone());
            if sess.messages.len() > 60 {
                let excess = sess.messages.len() - 60;
                sess.messages.drain(0..excess);
            }
            if let Ok(mut hist) = self.dialogue_histories.lock() {
                hist.insert(npc_id.to_string(), sess.messages.clone());
            }
            sess.clone()
        };
        self.record_journal(
            None,
            "dialogue_message",
            format!("Chat [{}]: {} -> {}", npc_name, player_text, npc_reply),
            serde_json::json!({
                "npc_id": npc_id,
                "npc_name": npc_name,
                "player_bubble": player_bubble,
                "npc_bubble": npc_bubble,
                "session": session,
            }),
        );
        session
    }

    pub fn list_journal(&self, commit_filter: Option<&str>) -> Vec<SessionJournalEntry> {
        let entries = self.journal.lock().unwrap();
        match commit_filter {
            Some(cid) => entries
                .iter()
                .filter(|e| e.commit_id.as_deref() == Some(cid))
                .cloned()
                .collect(),
            None => entries.clone(),
        }
    }

    fn record_journal(
        &self,
        commit_id: Option<CommitId>,
        kind: &str,
        summary: String,
        payload: serde_json::Value,
    ) {
        let entry = SessionJournalEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now().to_rfc3339(),
            commit_id,
            kind: kind.to_string(),
            summary,
            payload,
        };
        if let Ok(mut list) = self.journal.lock() {
            list.push(entry.clone());
        }
        let _ = self.events_tx.send(entry);
    }

    async fn ensure_head(&self, game_time: f64) -> DomainResult<CommitId> {
        if let Some(head) = self.kg.head().await? {
            return Ok(head);
        }
        self.kg
            .init_from_world_pack(&self.world_pack, game_time)
            .await
    }

    async fn check_and_commit_escalations(
        &self,
        head: &CommitId,
        game_time: f64,
    ) -> DomainResult<CommitId> {
        let events = self.kg.list_world_events(head).await?;
        let already = self.kg.list_triggered_escalations(head).await?;
        let engine = ReputationEscalationEngine::default();
        let triggered = engine
            .evaluate_and_emit(
                &self.world_pack,
                &events,
                &already,
                game_time,
                self.debug_cb.as_ref(),
            )
            .await;
        if triggered.is_empty() {
            return Ok(head.clone());
        }
        let mut deltas = Vec::new();
        let mut summaries = Vec::new();
        for (key, ev) in triggered {
            summaries.push(ev.summary.clone());
            deltas.push(GraphDelta::RecordEscalation(key));
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: ev.id.clone(),
                kind: NodeKind::Event,
                label: ev.event_kind.clone(),
                summary: ev.summary.clone(),
                game_time: ev.game_time,
                metadata: std::collections::HashMap::from([
                    ("location_id".into(), serde_json::json!(ev.location_id)),
                    ("escalated".into(), serde_json::json!(true)),
                    (
                        "propagation_radius".into(),
                        serde_json::json!(ev.propagation_radius),
                    ),
                ]),
            }));
            deltas.push(GraphDelta::RecordWorldEvent(ev));
        }
        let next = self
            .kg
            .append_commit(
                head,
                game_time,
                format!("Reputation Escalation ({})", summaries.len()),
                None,
                deltas,
            )
            .await?;
        self.record_journal(
            Some(next.clone()),
            "reputation_escalated",
            summaries.join(" | "),
            serde_json::json!({ "summaries": summaries }),
        );
        Ok(next)
    }

    /// Processes a single normalized `GameEvent` through the real Domain Core and returns outbound `GameCommand`s.
    pub async fn process_game_event(&self, event: GameEvent) -> DomainResult<Vec<GameCommand>> {
        // M20-2: Rotate per-session immutable SQLite audit file FIRST on SessionNewGame / SessionLoad.
        match &event {
            GameEvent::SessionNewGame { world_pack, .. } => {
                let _ = self
                    .session_audit
                    .open_new_session(&format!("new_game_{world_pack}"), None, None)
                    .await;
            }
            GameEvent::SessionLoad {
                save_name,
                player_name,
                commit_id,
            } => {
                let cid = if commit_id.trim().is_empty() {
                    None
                } else {
                    Some(commit_id.as_str())
                };
                let _ = self
                    .session_audit
                    .open_new_session(save_name, player_name.as_deref(), cid)
                    .await;
            }
            _ => {}
        }

        // M20-2: Append full raw inbound GameEvent / CommandAck into the active session SQLite file.
        let ev_json = serde_json::to_value(&event).unwrap_or_default();
        let head_commit = self.kg.head().await.ok().flatten();
        match &event {
            GameEvent::CommandAck {
                request_id,
                command,
                success,
                detail,
                ..
            } => {
                let _ = self
                    .session_audit
                    .append(NewAuditRecord {
                        game_time_hours: self.current_game_time(),
                        commit_id: head_commit,
                        correlation_id: if request_id.is_empty() {
                            None
                        } else {
                            Some(request_id.clone())
                        },
                        stream_kind: AuditStreamKind::CommandAck,
                        source: "skse".into(),
                        summary: format!("CommandAck({command}, ok={success}): {detail}"),
                        raw_json: ev_json.to_string(),
                    })
                    .await;
            }
            _ => {
                let ev_type = ev_json
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("game_event");
                let _ = self
                    .session_audit
                    .append(NewAuditRecord {
                        game_time_hours: self.current_game_time(),
                        commit_id: head_commit,
                        correlation_id: None,
                        stream_kind: AuditStreamKind::GameEvent,
                        source: "skse".into(),
                        summary: format!("GameEvent::{ev_type}"),
                        raw_json: ev_json.to_string(),
                    })
                    .await;
            }
        }

        let cmds = self.process_game_event_inner(event).await?;

        // M20-2: Append any synchronous outbound GameCommands returned to the game client.
        if !cmds.is_empty() {
            let post_commit = self.kg.head().await.ok().flatten();
            let gt = self.current_game_time();
            for cmd in &cmds {
                let cmd_json = serde_json::to_value(cmd).unwrap_or_default();
                let corr_id = cmd_json
                    .pointer("/payload/request_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let cmd_type = cmd_json
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("command");
                let _ = self
                    .session_audit
                    .append(NewAuditRecord {
                        game_time_hours: gt,
                        commit_id: post_commit.clone(),
                        correlation_id: corr_id,
                        stream_kind: AuditStreamKind::GameCommand,
                        source: "sidecar".into(),
                        summary: format!("GameCommand::{cmd_type}"),
                        raw_json: cmd_json.to_string(),
                    })
                    .await;
            }
        }

        Ok(cmds)
    }

    async fn process_game_event_inner(&self, event: GameEvent) -> DomainResult<Vec<GameCommand>> {
        self.debug_cb
            .emit(
                "ws:game_event_received",
                serde_json::to_value(&event).unwrap_or_default(),
            )
            .await;

        self.debug_gate.pause_if_step_mode("game_event", 1).await;

        // M19-3: Evaluate Declarative Multi-Stage Quest Lifecycle Engine reactively on every GameEvent.
        let lifecycle_transitions = self
            .quest_lifecycle
            .lock()
            .map(|mut engine| engine.on_game_event(&event, self.current_game_time()))
            .unwrap_or_default();
        let lifecycle_handled = !lifecycle_transitions.is_empty();
        if lifecycle_handled {
            self.handle_quest_lifecycle_transitions(
                lifecycle_transitions,
                self.current_game_time(),
            )
            .await;
        }

        // DEV-6: Evaluate decoupled Template Quest Engine transitions reactively on every inbound GameEvent.
        let quest_transitions = self
            .quest_templates
            .lock()
            .map(|mut engine| engine.on_game_event(&event))
            .unwrap_or_default();
        for (transition, cmds) in quest_transitions {
            match &transition {
                QuestTransition::TargetBound { quest_id, form_id } => {
                    self.record_journal(
                        None,
                        "template_quest_target_bound",
                        format!("Template Quest {quest_id} bound spawned target {form_id}"),
                        serde_json::to_value(&transition).unwrap_or_default(),
                    );
                }
                QuestTransition::Completed {
                    quest_id,
                    title,
                    reward_gold,
                } => {
                    self.debug_cb
                        .emit(
                            "quest:template_completed",
                            serde_json::to_value(&transition).unwrap_or_default(),
                        )
                        .await;
                    self.record_journal(
                        None,
                        "template_quest_completed",
                        format!(
                            "Template Quest Completed: {title} ({quest_id}, reward {reward_gold}g)"
                        ),
                        serde_json::to_value(&transition).unwrap_or_default(),
                    );
                }
            }
            for cmd in cmds {
                let _ = self.push_game_command(cmd).await;
            }
        }

        match event {
            GameEvent::SessionNewGame {
                game_id,
                world_pack,
            } => {
                self.close_active_dialogue(None, 0.0);
                self.orchestrator.live_perception().clear();
                self.last_rumor_cron_day.store(-1, Ordering::SeqCst);
                let cid = self.kg.init_from_world_pack(&self.world_pack, 0.0).await?;
                self.record_journal(
                    Some(cid.clone()),
                    "session_new_game",
                    format!("New game ({game_id} / {world_pack})"),
                    serde_json::json!({ "commit_id": cid }),
                );
                self.arm_life_loop("new_game", &cid).await;
                Ok(vec![GameCommand::ConsoleNotice {
                    text: format!("AI Core initialized (commit {cid})"),
                }])
            }
            GameEvent::SessionSave {
                save_name,
                game_time_hours,
            } => {
                let parent = self.ensure_head(game_time_hours).await?;
                let cid = self
                    .kg
                    .append_commit(
                        &parent,
                        game_time_hours,
                        format!("Save: {save_name}"),
                        Some(save_name.clone()),
                        Vec::new(),
                    )
                    .await?;
                self.orchestrator.npc_sessions().snapshot_commit(&cid);
                self.record_journal(
                    Some(cid.clone()),
                    "session_save",
                    format!("Saved '{save_name}' -> commit {cid}"),
                    serde_json::json!({ "save_name": save_name, "commit_id": cid }),
                );
                Ok(vec![GameCommand::SaveCommitAck {
                    commit_id: cid,
                    save_name,
                }])
            }
            GameEvent::SessionLoad {
                commit_id,
                save_name,
                player_name,
            } => {
                if let Some(clean_name) = player_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                {
                    if let Ok(mut guard) = self.active_player_name.lock() {
                        *guard = Some(clean_name.clone());
                    }
                    self.orchestrator.set_protagonist_name(Some(clean_name));
                }
                self.close_active_dialogue(None, self.current_game_time());
                self.orchestrator.live_perception().clear();
                self.orchestrator.callback_scheduler().reset_on_save_load();
                match self.kg.checkout(&commit_id).await {
                    Ok(rec) => {
                        self.last_rumor_cron_day.store(-1, Ordering::SeqCst);
                        self.orchestrator
                            .npc_sessions()
                            .restore_commit(&rec.commit_id);
                        self.record_journal(
                            Some(rec.commit_id.clone()),
                            "session_load",
                            format!("Loaded '{save_name}' -> HEAD switched to {}", rec.commit_id),
                            serde_json::json!({ "save_name": save_name, "commit_id": rec.commit_id }),
                        );
                        self.arm_life_loop(&save_name, &rec.commit_id).await;
                        Ok(vec![GameCommand::ConsoleNotice {
                            text: format!(
                                "AI Core loaded save '{save_name}' (commit {})",
                                rec.commit_id
                            ),
                        }])
                    }
                    Err(DomainError::CommitNotFound(_)) => {
                        // Orphan .skse commit_id (from another DB or pre-mod save):
                        // NEVER leave HEAD on a stale future timeline — fork cleanly from `new_game` root.
                        let commits = self.kg.list_commits().await?;
                        let root_cid = match commits.iter().find(|c| c.parent_id.is_none()) {
                            Some(root) => {
                                self.kg.checkout(&root.commit_id).await?;
                                root.commit_id.clone()
                            }
                            None => self.kg.init_from_world_pack(&self.world_pack, 0.0).await?,
                        };
                        let fallback_cid = self
                            .kg
                            .append_commit(
                                &root_cid,
                                0.0,
                                format!("FallbackLoad: {save_name} (unknown commit {commit_id})"),
                                Some(save_name.clone()),
                                Vec::new(),
                            )
                            .await?;
                        self.debug_cb
                            .emit(
                                "session:load_fallback",
                                serde_json::json!({
                                    "requested_commit_id": commit_id,
                                    "root_commit_id": root_cid,
                                    "fallback_commit_id": fallback_cid,
                                    "save_name": save_name,
                                }),
                            )
                            .await;
                        self.record_journal(
                            Some(fallback_cid.clone()),
                            "session_load_fallback",
                            format!(
                                "Unknown save commit {commit_id} for '{save_name}' -> forked clean branch {fallback_cid} from root {root_cid}"
                            ),
                            serde_json::json!({
                                "requested_commit_id": commit_id,
                                "root_commit_id": root_cid,
                                "fallback_commit_id": fallback_cid,
                                "save_name": save_name,
                            }),
                        );
                        self.arm_life_loop(&save_name, &fallback_cid).await;
                        Ok(vec![GameCommand::ConsoleNotice {
                            text: format!(
                                "AI Core forked clean branch for '{save_name}' (commit {fallback_cid})"
                            ),
                        }])
                    }
                    Err(e) => Err(e),
                }
            }
            GameEvent::DialogueStarted {
                npc_id,
                npc_name,
                scene,
            }
            | GameEvent::NpcActivated {
                npc_id,
                npc_name,
                scene,
            } => {
                let mut head = self.ensure_head(scene.game_time_hours).await?;
                if self.kg.get_npc(&head, &npc_id).await?.is_none() {
                    let loc = if self
                        .world_pack
                        .locations
                        .iter()
                        .any(|l| l.id == scene.location_id)
                    {
                        scene.location_id.clone()
                    } else {
                        self.world_pack
                            .locations
                            .first()
                            .map(|l| l.id.clone())
                            .unwrap_or_else(|| "whiterun".into())
                    };
                    let dynamic_npc = NpcProfile {
                        id: npc_id.clone(),
                        name: npc_name.clone(),
                        race: "Nord".into(),
                        gender: "Unknown".into(),
                        current_location: loc.clone(),
                        factions: vec![],
                        traits: vec!["citizen".into()],
                        base_lore: format!("{npc_name}, an inhabitant of {loc}."),
                        player_relationship: 0.0,
                        capabilities: vec![
                            "give_item".into(),
                            "drop_item".into(),
                            "sit".into(),
                            "give_currency".into(),
                            "request_currency".into(),
                            "send_async_message".into(),
                            "look_at".into(),
                            "perceive_surroundings".into(),
                            "start_template_quest".into(),
                            "get_relationship".into(),
                            "adjust_relationship".into(),
                            "schedule_callback".into(),
                            "cancel_callback".into(),
                            "list_callbacks".into(),
                            "think_aloud".into(),
                        ],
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
                    head = self
                        .kg
                        .append_commit(
                            &head,
                            scene.game_time_hours,
                            format!("Discovered NPC {npc_name} ({npc_id})"),
                            None,
                            vec![
                                GraphDelta::UpsertNpc(dynamic_npc),
                                GraphDelta::GrantAcl(AclGrant {
                                    node_id: npc_id.clone(),
                                    scope: AclScope::Location(loc),
                                    known_since_game_time: scene.game_time_hours,
                                    certainty: 1.0,
                                    distortion_note: None,
                                    provenance: Some(domain::EpistemicProvenance::CanonicalKnowledge),
                                }),
                            ],
                        )
                        .await?;
                }

                let prewarm = self
                    .orchestrator
                    .prewarm_dialogue(&head, &npc_id, &scene)
                    .await?;
                self.record_journal(
                    Some(head),
                    "dialogue_prewarm",
                    format!(
                        "Pre-warmed {} ({} visible nodes, {} tools)",
                        npc_name,
                        prewarm.knowledge.nodes.len(),
                        prewarm.eligible_tools.len()
                    ),
                    serde_json::json!({
                        "npc_id": npc_id,
                        "npc_name": npc_name,
                        "visible_nodes": prewarm.knowledge.nodes.len(),
                        "tools": prewarm.eligible_tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
                    }),
                );
                // M28-2 (journal#566): Activate Mobile Companion Telegram-style chat tab on dialogue open.
                let _ = self
                    .open_active_dialogue(
                        npc_id.clone(),
                        npc_name.clone(),
                        scene.location_id.clone(),
                        scene.game_time_hours,
                    )
                    .await;
                Ok(vec![GameCommand::ConsoleNotice {
                    text: format!(
                        "AI Core ready for {} ({} known facts)",
                        npc_name,
                        prewarm.knowledge.nodes.len()
                    ),
                }])
            }
            GameEvent::DialogueEnded {
                npc_id,
                game_time_hours,
            } => {
                let resolved = match npc_id {
                    Some(id) => Some(self.resolve_canonical_npc_id(&id, None, None).await),
                    None => None,
                };
                self.close_active_dialogue(resolved.as_deref(), game_time_hours);
                Ok(Vec::new())
            }
            GameEvent::WorldEventOccurred(ev) => {
                self.bump_game_time(ev.game_time);
                let head = self.ensure_head(ev.game_time).await?;
                let game_time = ev.game_time;
                let summary = format!("WorldEvent: {} @ {} — {}", ev.event_kind, ev.location_id, ev.summary);
                let payload = serde_json::to_value(&ev).unwrap_or_default();
                let witness_count = ev.witnesses.len();
                let is_player_event = ev.actor_id == "player";
                let ev_loc = ev.location_id.clone();
                let ev_kind = ev.event_kind.clone();
                let ev_summary = ev.summary.clone();
                let next = self.orchestrator.record_world_event(&head, ev).await?;
                self.record_journal(Some(next.clone()), "world_event", summary, payload);
                let _ = self.check_and_commit_escalations(&next, game_time).await?;
                // M13 / journal#285: High-severity witnessed player events (e.g. assault/combat)
                // are immediately persisted to the long-term KG and shown in the native HUD.
                if is_player_event && witness_count > 0 {
                    self.push_overlay_event(
                        "witness",
                        &ev_loc,
                        format!("{ev_summary} ({witness_count} witness(es) saved to KG)"),
                        ev_kind,
                        game_time,
                    )
                    .await;
                }
                Ok(Vec::new())
            }
            GameEvent::GameTimeAdvanced {
                new_game_time_hours,
            } => {
                self.bump_game_time(new_game_time_hours);
                let _ = self.run_daily_rumor_cron_if_needed(new_game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::PlayerUtterance {
                npc_id,
                text,
                mode,
                scene,
            } => {
                struct InFlightGuard<'a>(&'a std::sync::atomic::AtomicUsize);
                impl Drop for InFlightGuard<'_> {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
                    }
                }
                self.player_utterances_in_flight
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                let _in_flight_guard = InFlightGuard(&self.player_utterances_in_flight);
                let npc_id = self.resolve_canonical_npc_id(&npc_id, None, None).await;
                self.bump_game_time(scene.game_time_hours);
                // M21-2: Auto-detect player language from utterance and propagate globally to all agents & Orchestrator.
                if let Some(new_lang) = self.language_tracker.observe_player_input(&text, None) {
                    let payload = serde_json::to_value(&new_lang).unwrap_or_default();
                    self.debug_cb.emit("language:updated", payload.clone()).await;
                    self.record_journal(
                        None,
                        "language_updated",
                        format!(
                            "Active language auto-switched to {} ({})",
                            new_lang.display_name, new_lang.effective_code
                        ),
                        payload,
                    );
                }
                let head = self.ensure_head(scene.game_time_hours).await?;
                let out = self
                    .orchestrator
                    .handle_player_input(&head, &npc_id, &text, mode, &scene)
                    .await?;
                self.record_journal(
                    Some(out.new_commit_id.clone()),
                    "dialogue_turn",
                    format!("[{:?}] Player -> {}: {} | Reply: {}", mode, npc_id, text, out.reply_text),
                    serde_json::to_value(&out).unwrap_or_default(),
                );
                // P-4 Tier 2 Scribe + Gatekeeper (personal facts, clamped drift, gossip candidates).
                let npc_name = self
                    .kg
                    .get_npc(&out.new_commit_id, &npc_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|n| n.name)
                    .unwrap_or_else(|| npc_id.clone());
                let reply_audio_path = out.commands.iter().find_map(|c| match c {
                    GameCommand::NpcSpeak { audio_path, .. } => audio_path.clone(),
                    _ => None,
                });
                let mode_label = match mode {
                    domain::InputMode::Speech => "speech",
                    domain::InputMode::Interact => "interact",
                };
                let _ = self.append_active_dialogue_turn(
                    &npc_id,
                    &npc_name,
                    &scene.location_id,
                    &text,
                    mode_label,
                    &out.reply_text,
                    reply_audio_path,
                    scene.game_time_hours,
                );
                let scribe_in = MemoryExtractionInput {
                    npc_id: npc_id.clone(),
                    npc_name,
                    speaker_text: text,
                    npc_reply: out.reply_text.clone(),
                    scene: scene.clone(),
                    game_time: scene.game_time_hours,
                };
                if let Ok((scribe_commit, gk)) = self
                    .orchestrator
                    .run_memory_scribe(&out.new_commit_id, &scribe_in)
                    .await
                    && gk.accepted_proposals > 0
                {
                    self.record_journal(
                        Some(scribe_commit.clone()),
                        "memory_committed",
                        format!(
                            "Scribe committed {} proposals ({} deltas) for {}",
                            gk.accepted_proposals,
                            gk.deltas.len(),
                            npc_id
                        ),
                        serde_json::json!({
                            "npc_id": npc_id,
                            "accepted": gk.accepted_proposals,
                            "rejected_scopes": gk.rejected_scopes,
                            "clamped_shifts": gk.clamped_shifts,
                            "hud_notices": gk.hud_notices,
                        }),
                    );
                    // M15-1 (journal#318, journal#319): Emit high-signal Telltale-style
                    // memory & relationship-shift HUD notices to Skyrim + Android SSE.
                    for notice in &gk.hud_notices {
                        self.push_overlay_event(
                            "memory",
                            &scribe_in.npc_name,
                            notice.clone(),
                            format!("committed to {} KG", scribe_in.npc_name),
                            scene.game_time_hours,
                        )
                        .await;
                    }
                    for (delta, reason) in &gk.relationship_shifts {
                        let dir = if *delta >= 0.0 {
                            format!("improved (+{:.0})", delta)
                        } else {
                            format!("worsened ({:.0})", delta)
                        };
                        self.push_overlay_event(
                            "relationship",
                            &scribe_in.npc_name,
                            format!(
                                "{}'s opinion of you {} — {}",
                                scribe_in.npc_name, dir, reason
                            ),
                            format!("delta={:+.1}", delta),
                            scene.game_time_hours,
                        )
                        .await;
                    }
                }
                // M4A-3 (journal#134): Route AI NPC MCP actions to live Skyrim execution handles
                // (Template Quest Engine + outbound WS push + `ai:mcp_action_dispatched` callback).
                // If an ActionGraph / social-verification pipeline is present, flush the NPC's
                // initial spoken reply to SKSE *before* awaiting the physical walk + conversation
                // pipeline so the NPC speaks as they depart rather than after arriving.
                let has_action_pipeline = out.commands.iter().any(|c| {
                    matches!(
                        c,
                        GameCommand::ExecuteWorldAction { tool_name, .. }
                            if tool_name == domain::TOOL_EXECUTE_ACTION_PIPELINE
                                || tool_name == domain::TOOL_VERIFY_CLAIM_WITH_NPC
                    )
                });
                let mut final_cmds = Vec::new();
                let mut deferred_commands = Vec::with_capacity(out.commands.len());
                for mut cmd in out.commands {
                    if has_action_pipeline
                        && matches!(
                            cmd,
                            GameCommand::NpcSpeak { .. } | GameCommand::NpcSpeakAmbient { .. }
                        )
                    {
                        self.apply_rvc_to_speak_command(&mut cmd).await;
                        let _ = self.push_game_command(cmd).await;
                    } else {
                        deferred_commands.push(cmd);
                    }
                }
                for cmd in deferred_commands {
                    match &cmd {
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_EXECUTE_ACTION_PIPELINE => {
                            match domain::parse_action_graph_plan(action_npc_id, args, 0) {
                                Ok(plan) => {
                                    self.dispatch_action_pipeline(plan, &scene.location_id)
                                        .await;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        actor_id = %action_npc_id,
                                        error = %err,
                                        "Invalid ActionGraphPlan rejected by guardrails"
                                    );
                                }
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_VERIFY_CLAIM_WITH_NPC => {
                            if let Some(vreq) = domain::parse_social_verification_request(args) {
                                let plan = domain::lower_social_verification_to_plan(
                                    action_npc_id,
                                    &vreq,
                                    0,
                                );
                                self.dispatch_action_pipeline(plan, &scene.location_id)
                                    .await;
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_OFFER_DYNAMIC_QUEST => {
                            match self.handle_offer_dynamic_quest(&action_npc_id, &args).await {
                                Ok(inst) => {
                                    tracing::info!(
                                        npc_id = %action_npc_id,
                                        quest_id = %inst.quest_id,
                                        template_id = %inst.template_id,
                                        "NPC-authored dynamic quest validated and materialized"
                                    );
                                }
                                Err(rej) => {
                                    tracing::warn!(
                                        npc_id = %action_npc_id,
                                        rejection = %rej,
                                        "NPC-authored dynamic quest rejected by role/trust gate"
                                    );
                                }
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == domain::TOOL_SPREAD_WORD
                            || tool_name == domain::TOOL_SEED_RUMOR =>
                        {
                            match self
                                .handle_seed_rumor(
                                    &action_npc_id,
                                    &scribe_in.scene.location_id,
                                    &args,
                                )
                                .await
                            {
                                Ok(seeded) => {
                                    tracing::info!(
                                        npc_id = %action_npc_id,
                                        rumor_id = %seeded.rumor_id,
                                        is_bait = seeded.is_bait,
                                        topic = %seeded.topic,
                                        "NPC spread word-of-mouth rumor into KG"
                                    );
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        npc_id = %action_npc_id,
                                        error = %err,
                                        "NPC spread_word execution failed"
                                    );
                                }
                            }
                        }
                        GameCommand::ExecuteWorldAction {
                            npc_id: action_npc_id,
                            tool_name,
                            args,
                            ..
                        } if tool_name == "start_template_quest" => {
                            let req = QuestTemplateRequest {
                                quest_id: args
                                    .get("quest_id")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string()),
                                giver_npc_id: action_npc_id.clone(),
                                giver_name: scribe_in.npc_name.clone(),
                                title: args
                                    .get("title")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("AI Dynamic Quest")
                                    .to_string(),
                                description: args
                                    .get("description")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                reward_gold: args
                                    .get("reward_gold")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(100)
                                    as i32,
                                template: serde_json::from_value(
                                    args.get("template")
                                        .cloned()
                                        .unwrap_or(serde_json::Value::Null),
                                )
                                .unwrap_or(domain::QuestTemplateKind::PersuadeNpc {
                                    target_npc_id: action_npc_id.clone(),
                                    target_npc_name: scribe_in.npc_name.clone(),
                                    required_keywords: vec![],
                                }),
                            };
                            let (active, receivers) = self.start_template_quest(req).await;
                            self.debug_cb
                                .emit(
                                    "ai:mcp_action_dispatched",
                                    serde_json::json!({
                                        "npc_id": action_npc_id,
                                        "tool": "start_template_quest",
                                        "quest_id": active.quest_id,
                                        "receivers": receivers,
                                    }),
                                )
                                .await;
                        }
                        GameCommand::TransferCurrency { .. }
                        | GameCommand::RequestPlayerConsent { .. }
                        | GameCommand::SpawnCourierNote { .. }
                        | GameCommand::LookAt { .. } => {
                            let receivers = self.push_game_command(cmd.clone()).await;
                            self.debug_cb
                                .emit(
                                    "ai:mcp_action_dispatched",
                                    serde_json::json!({
                                        "npc_id": npc_id,
                                        "command": cmd,
                                        "receivers": receivers,
                                    }),
                                )
                                .await;
                        }
                        _ => {
                            let mut cmd = cmd;
                            self.apply_rvc_to_speak_command(&mut cmd).await;
                            final_cmds.push(cmd);
                        }
                    }
                }
                Ok(final_cmds)
            }
            GameEvent::LocationEntered {
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                // M50-3 (journal#884, #888): Auto-close stale 1-on-1 dialogue when entering a different cell/hold.
                if let Some(sess) = self.active_dialogue().filter(|s| s.active)
                    && !sess.location_id.is_empty()
                    && !sess.location_id.eq_ignore_ascii_case(&location_id)
                {
                    self.close_active_dialogue(Some(&sess.npc_id), game_time_hours);
                }
                self.pending_scenarios.set_player_location(&location_id);
                // M17-2: Materialize any deferred Director scenarios queued for this settlement!
                let pending_entries = self.pending_scenarios.drain_for_location(&location_id);
                if !pending_entries.is_empty() {
                    let count = pending_entries.len();
                    for entry in &pending_entries {
                        self.game_stream_adapter
                            .materialize_directive(&entry.directive, game_time_hours)
                            .await;
                    }
                    let directive_kinds: Vec<&'static str> = pending_entries
                        .iter()
                        .map(|e| e.directive.kind())
                        .collect();
                    self.debug_cb
                        .emit(
                            "scene:arrival_materialized",
                            serde_json::json!({
                                "location_id": location_id,
                                "materialized_count": count,
                                "directive_kinds": directive_kinds,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    self.debug_cb
                        .emit(
                            "director:scenario_materialized",
                            serde_json::json!({
                                "location_id": location_id,
                                "materialized_count": count,
                                "game_time_hours": game_time_hours,
                            }),
                        )
                        .await;
                    self.push_overlay_event(
                        "scenario",
                        &location_id,
                        format!("Materialized {count} deferred director scenario directive(s) upon arrival"),
                        "Location-aware deferred materialization",
                        game_time_hours,
                    )
                    .await;
                }
                // M14-1 (journal#300): Immediately evict stale spawn-zone agents from previous
                // settlements so teleporting Whiterun -> Riften cleanly rebinds the 5-NPC pool.
                let evicted = self
                    .orchestrator
                    .live_perception()
                    .evict_outside_location(&location_id);
                if evicted > 0 {
                    self.push_overlay_event(
                        "life",
                        "Agent Pool",
                        format!(
                            "Entered {location_id}: released {evicted} agent slot(s) from previous settlement"
                        ),
                        "5-NPC dynamic spawn-zone pool",
                        game_time_hours,
                    )
                    .await;
                }
                let head = self.ensure_head(game_time_hours).await?;
                let (next, cmds) = self
                    .orchestrator
                    .handle_location_entered(&head, &location_id, game_time_hours)
                    .await?;
                if !cmds.is_empty() {
                    self.record_journal(
                        Some(next.clone()),
                        "aftermath_materialized",
                        format!("Entered {location_id}: materialized {} aftermath(s)", cmds.len()),
                        serde_json::to_value(&cmds).unwrap_or_default(),
                    );
                }
                // Fix journal#277: Do NOT run synchronous all-NPC worldview synthesis inside
                // LocationEntered (which stalled WS read loops for ~90s on large settlements).
                // AiLifeLoop already synthesizes worldviews asynchronously & rate-limited for
                // the nearby 10-NPC Economy Circle.
                Ok(cmds)
            }
            GameEvent::SimulationTick {
                player_location,
                game_time_hours,
                seed,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                match self
                    .orchestrator
                    .run_offline_simulation_tick(&head, &player_location, game_time_hours, seed)
                    .await?
                {
                    Some((next, outcome, cmds)) => {
                        self.record_journal(
                            Some(next),
                            "offline_sim",
                            format!(
                                "OfflineSim: {} @ {} ({})",
                                outcome.event.event_kind,
                                outcome.event.location_id,
                                outcome
                                    .quest
                                    .as_ref()
                                    .map(|q| q.title.as_str())
                                    .unwrap_or("no quest")
                            ),
                            serde_json::to_value(&outcome).unwrap_or_default(),
                        );
                        Ok(cmds)
                    }
                    None => Ok(Vec::new()),
                }
            }
            GameEvent::CombatHit {
                attacker_id,
                target_id,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                let attacker_id = self.resolve_cached_canonical_id(&attacker_id);
                let target_id = self.resolve_cached_canonical_id(&target_id);
                let witnesses: Vec<String> = witnesses
                    .into_iter()
                    .map(|w| self.resolve_cached_canonical_id(&w))
                    .collect();
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let bystander_ids: Vec<String> = witnesses
                    .iter()
                    .filter(|w| w.as_str() != target_id.as_str())
                    .cloned()
                    .collect();
                let has_bystanders = !bystander_ids.is_empty();
                let (propagation_radius, effective_witnesses) = if has_bystanders {
                    let mut all = witnesses;
                    if !all.contains(&target_id) {
                        all.push(target_id.clone());
                    }
                    (PropagationRadius::MaxHops(0), all)
                } else {
                    // Victim-only hit (zero bystanders): only the living victim knows;
                    // zero settlement blast_radius edges and zero local reputation leak (INV-1 / journal#84).
                    (PropagationRadius::WitnessesOnly, vec![target_id.clone()])
                };
                let target_name = self.resolve_actor_display_name(&head, &target_id).await;
                let attacker_name = self.resolve_actor_display_name(&head, &attacker_id).await;
                let ev = WorldEvent {
                    id: format!("ev_hit_{}", Uuid::new_v4().simple()),
                    event_kind: "combat_hit".into(),
                    actor_id: attacker_id,
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!("{attacker_name} struck {target_name} in {location_id}."),
                    significance: 0.45,
                    perception_radius_meters: 25.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius,
                    reputation_delta: -10.0,
                    witnesses: effective_witnesses,
                    involved_factions: vec![],
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    "combat_hit",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                let hud_summary = if has_bystanders {
                    let witness_names = self.format_witness_list(&next, &bystander_ids).await;
                    format!(
                        "{attacker_name} attacked {target_name} — witnessed by {witness_names} [saved to KG]"
                    )
                } else {
                    format!("{attacker_name} attacked {target_name} — no bystanders (victim-only)")
                };
                self.push_overlay_event(
                    "assault",
                    &location_id,
                    hud_summary,
                    format!("bystanders={}", bystander_ids.len()),
                    game_time_hours,
                )
                .await;
                Ok(Vec::new())
            }
            GameEvent::ActorDeath {
                killer_id,
                victim_id,
                victim_name,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                self.orchestrator.live_perception().remove_npc(&victim_id);
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let is_player_killer = killer_id == "player";
                let killer_name = self.resolve_actor_display_name(&head, &killer_id).await;
                let ev = WorldEvent {
                    id: format!("ev_death_{}", Uuid::new_v4().simple()),
                    event_kind: "actor_death".into(),
                    actor_id: killer_id.clone(),
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!(
                        "{victim_name} ({victim_id}) was slain by {killer_name} in {location_id}."
                    ),
                    significance: 0.85,
                    perception_radius_meters: 30.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: if is_player_killer {
                        PropagationRadius::Unbounded
                    } else {
                        PropagationRadius::MaxHops(2)
                    },
                    reputation_delta: if is_player_killer { -35.0 } else { 0.0 },
                    witnesses: witnesses.clone(),
                    involved_factions: vec![],
                };
                let after_ev = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                // INV-4: Mark actor dead in DAG so all future AI/LLM/banter/gossip calls are blocked
                // (loading an earlier save automatically revives them).
                let next = self
                    .kg
                    .append_commit(
                        &after_ev,
                        game_time_hours,
                        format!("ActorDied: {victim_name} ({victim_id})"),
                        None,
                        vec![GraphDelta::MarkActorDead {
                            actor_id: victim_id.clone(),
                            game_time: game_time_hours,
                        }],
                    )
                    .await?;
                self.debug_cb
                    .emit(
                        "actor:died",
                        serde_json::json!({
                            "commit_id": next,
                            "victim_id": victim_id,
                            "victim_name": victim_name,
                            "killer_id": killer_id,
                            "location_id": location_id,
                            "witnesses": witnesses,
                        }),
                    )
                    .await;
                self.record_journal(
                    Some(next.clone()),
                    "actor_death",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                // M29-2 (journal#540): Essential / major NPC death -> permanent SeveredProphecy KG record
                // + synchronous ConsequenceDirector & Decisions layer reaction (succession/retaliation).
                let canonical_victim = self
                    .resolve_canonical_npc_id(&victim_id, None, Some(&victim_name))
                    .await;
                let victim_profile = self
                    .world_pack
                    .npcs
                    .iter()
                    .find(|n| n.id.eq_ignore_ascii_case(&canonical_victim) || n.name.eq_ignore_ascii_case(&victim_name));
                let is_major_or_essential = victim_profile.map(|p| {
                    let hay = format!("{} {}", p.name, p.backstory).to_ascii_lowercase();
                    hay.contains("jarl")
                        || hay.contains("steward")
                        || hay.contains("commander")
                        || hay.contains("general")
                        || hay.contains("leader")
                        || hay.contains("guildmaster")
                        || hay.contains("arch-mage")
                        || hay.contains("harbinger")
                        || hay.contains("thane")
                        || hay.contains("ulfric")
                        || hay.contains("balgruuf")
                        || hay.contains("tullius")
                        || hay.contains("delphine")
                        || hay.contains("esbern")
                        || hay.contains("astrid")
                        || hay.contains("brynjolf")
                        || hay.contains("kodlak")
                        || self.universal_mortality()
                }).unwrap_or_else(|| self.universal_mortality());

                if is_major_or_essential {
                    let loc_name = self
                        .world_pack
                        .locations
                        .iter()
                        .find(|l| l.id == location_id)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| location_id.clone());
                    let sig = consequence_engine::InboundWorldSignal {
                        signal_id: format!("sig_essential_kill_{}", &Uuid::new_v4().simple().to_string()[..8]),
                        game_id: self.world_pack.game_id.clone(),
                        event_kind: "essential_npc_killed".into(),
                        category: "succession_crisis".into(),
                        location_id: location_id.clone(),
                        location_name: loc_name.clone(),
                        summary: format!(
                            "With the death of {victim_name} in {loc_name}, the thread of prophecy is severed — factions and local leaders scramble to fill the power vacuum."
                        ),
                        primary_actor_id: Some(canonical_victim.clone()),
                        primary_actor_name: Some(victim_name.clone()),
                        secondary_actor_id: None,
                        secondary_actor_name: None,
                        significance: 0.98,
                        game_time_hours,
                        metadata: std::collections::HashMap::from([
                            ("prophecy_severed".into(), serde_json::json!(true)),
                            ("universal_mortality".into(), serde_json::json!(self.universal_mortality())),
                        ]),
                    };
                    let mut consequence_id: Option<String> = None;
                    let mut decisions_triggered: usize = 0;
                    if let Ok(consequence_engine::EvaluationOutcome::Triggered { plan, .. }) =
                        self.consequence_director
                            .evaluate_signal(&sig, None, None, true)
                            .await
                    {
                        consequence_id = Some(plan.consequence_id.clone());
                        let mut cands = Vec::new();
                        if let Some(peer) = self
                            .world_pack
                            .npcs
                            .iter()
                            .find(|n| n.current_location == location_id && !n.id.eq_ignore_ascii_case(&canonical_victim))
                        {
                            cands.push(consequence_engine::DecisionCandidate {
                                actor_id: peer.id.clone(),
                                actor_name: peer.name.clone(),
                                actor_scope: consequence_engine::ActorScope::InSkyrimNpc,
                                location_id: location_id.clone(),
                                role: Some(peer.factions.first().cloned().unwrap_or_else(|| "hold_leader".into())),
                                mood_score: peer.mood_score,
                                motivations: peer.motivations.clone(),
                            });
                        }
                        if let Ok(decs) = self
                            .consequence_director
                            .evaluate_blast_radius_decisions(&plan, &cands)
                            .await
                        {
                            decisions_triggered = decs.len();
                        }
                    }
                    let _ = self
                        .push_game_command(GameCommand::ShowNotification {
                            text: format!(
                                "With {victim_name}'s death, the thread of prophecy is severed. The living world adapts."
                            ),
                        })
                        .await;
                    self.debug_cb
                        .emit(
                            "world:essential_npc_killed",
                            serde_json::json!({
                                "npc_id": canonical_victim,
                                "npc_name": victim_name,
                                "location_id": location_id,
                                "consequence_id": consequence_id,
                                "decisions_triggered": decisions_triggered,
                                "prophecy_severed": true,
                            }),
                        )
                        .await;
                } else if is_player_killer {
                    let loc_name = self
                        .world_pack
                        .locations
                        .iter()
                        .find(|l| l.id == location_id)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| location_id.clone());
                    self.spawn_director_signal(consequence_engine::InboundWorldSignal {
                        signal_id: format!("sig_kill_{}_{}", victim_id, Uuid::new_v4().simple()),
                        game_id: self.world_pack.game_id.clone(),
                        event_kind: "player_kill".into(),
                        category: "combat".into(),
                        location_id: location_id.clone(),
                        location_name: loc_name,
                        summary: format!("The player killed {victim_name} in {location_id}."),
                        primary_actor_id: Some(victim_id.clone()),
                        primary_actor_name: Some(victim_name.clone()),
                        secondary_actor_id: None,
                        secondary_actor_name: None,
                        significance: 0.78,
                        game_time_hours,
                        metadata: std::collections::HashMap::new(),
                    });
                }
                let hud_summary = if !witnesses.is_empty() {
                    let witness_names = self.format_witness_list(&next, &witnesses).await;
                    format!(
                        "{victim_name} slain by {killer_name} — witnessed by {witness_names} [saved to KG]"
                    )
                } else {
                    format!("{victim_name} slain by {killer_name} — unwitnessed (INV-1)")
                };
                self.push_overlay_event(
                    "death",
                    &location_id,
                    hud_summary,
                    format!("witnesses={}", witnesses.len()),
                    game_time_hours,
                )
                .await;
                Ok(Vec::new())
            }
            GameEvent::PlayerDied {
                killer_id,
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let next = self
                    .kg
                    .append_commit(
                        &head,
                        game_time_hours,
                        format!("PlayerDied by {killer_id} @ {location_id}"),
                        None,
                        vec![GraphDelta::MarkPlayerDead {
                            game_time: game_time_hours,
                        }],
                    )
                    .await?;
                self.debug_cb
                    .emit(
                        "player:died",
                        serde_json::json!({
                            "commit_id": next,
                            "killer_id": killer_id,
                            "location_id": location_id,
                            "game_time_hours": game_time_hours,
                        }),
                    )
                    .await;
                self.disarm_life_loop("player_died");
                self.record_journal(
                    Some(next),
                    "player_died",
                    format!("Player died (slain by {killer_id} in {location_id}) — AI calls blocked until save load."),
                    serde_json::json!({
                        "killer_id": killer_id,
                        "location_id": location_id,
                        "game_time_hours": game_time_hours,
                    }),
                );
                Ok(vec![GameCommand::ConsoleNotice {
                    text: "AI Core paused: player died (load a save to resume)".into(),
                }])
            }
            GameEvent::CrimeDetected {
                actor_id,
                crime_kind,
                location_id,
                game_time_hours,
                witnesses,
                reputation_delta,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let rep = if reputation_delta.abs() > f32::EPSILON {
                    reputation_delta
                } else {
                    -25.0
                };
                let ev = WorldEvent {
                    id: format!("ev_crime_{}", Uuid::new_v4().simple()),
                    event_kind: crime_kind.clone(),
                    actor_id,
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!("Crime ({crime_kind}) committed in {location_id}."),
                    significance: 0.6,
                    perception_radius_meters: 15.0,
                    perception_channel: PerceptionChannel::DetectionOnly,
                    propagation_radius: PropagationRadius::MaxHops(0),
                    reputation_delta: rep,
                    witnesses,
                    involved_factions: vec![],
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    "crime_detected",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                if ev.actor_id.eq_ignore_ascii_case("player") && !ev.witnesses.is_empty() {
                    let loc_name = self
                        .world_pack
                        .locations
                        .iter()
                        .find(|l| l.id == location_id)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| location_id.clone());
                    self.spawn_director_signal(consequence_engine::InboundWorldSignal {
                        signal_id: format!("sig_crime_{}", Uuid::new_v4().simple()),
                        game_id: self.world_pack.game_id.clone(),
                        event_kind: "player_crime".into(),
                        category: "crime".into(),
                        location_id: location_id.clone(),
                        location_name: loc_name,
                        summary: format!("Player was caught committing {crime_kind} in {location_id}."),
                        primary_actor_id: ev.witnesses.first().cloned(),
                        primary_actor_name: None,
                        secondary_actor_id: None,
                        secondary_actor_name: None,
                        significance: 0.75,
                        game_time_hours,
                        metadata: std::collections::HashMap::new(),
                    });
                }
                let crime_hud = if !ev.witnesses.is_empty() {
                    let witness_names = self.format_witness_list(&next, &ev.witnesses).await;
                    format!(
                        "Crime ({crime_kind}) — witnessed by {witness_names} [saved to KG]"
                    )
                } else {
                    format!("Crime ({crime_kind}) — unwitnessed (INV-1)")
                };
                self.push_overlay_event(
                    "crime",
                    &location_id,
                    crime_hud,
                    format!("witnesses={}", ev.witnesses.len()),
                    game_time_hours,
                )
                .await;
                let triggers = self
                    .sensory_triggers
                    .lock()
                    .map(|mut eng| {
                        eng.evaluate_crime(
                            &ev.witnesses,
                            &crime_kind,
                            &ev.location_id,
                            game_time_hours,
                        )
                    })
                    .unwrap_or_default();
                let mut cmds = Vec::new();
                for trig in triggers {
                    self.debug_cb
                        .emit(
                            "sensory:trigger_fired",
                            serde_json::to_value(&trig).unwrap_or_default(),
                        )
                        .await;
                    self.record_journal(
                        None,
                        "sensory_trigger",
                        trig.summary.clone(),
                        serde_json::to_value(&trig).unwrap_or_default(),
                    );
                    cmds.push(GameCommand::ShowNotification {
                        text: trig.summary.clone(),
                    });
                }
                Ok(cmds)
            }
            GameEvent::QuestStageChanged {
                quest_id,
                stage,
                location_id,
                game_time_hours,
                summary,
                witnesses,
                quest_name,
                quest_type,
                is_completed,
            } => {
                self.bump_game_time(game_time_hours);
                // M24-1 (#451, #456): Filter out unnamed internal engine quests, stage-0 init noise,
                // and internal WICourier system quest (0x00039F82) before KG/reputation updates.
                let qname_trimmed = quest_name.as_deref().map(str::trim).unwrap_or("");
                let is_system_courier = quest_id.eq_ignore_ascii_case("0x00039F82");
                if (qname_trimmed.is_empty() && self.world_pack.resolve_quest_event(&quest_id, stage, &location_id, game_time_hours, vec![]).is_none())
                    || (stage == 0 && !is_completed)
                    || is_system_courier
                {
                    self.debug_cb
                        .emit(
                            "reputation:quest_stage_ignored",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "quest_name": quest_name,
                                "stage": stage,
                                "is_completed": is_completed,
                                "reason": if is_system_courier {
                                    "internal_wicourier_quest"
                                } else if stage == 0 {
                                    "stage_zero_init"
                                } else {
                                    "unnamed_internal_quest"
                                }
                            }),
                        )
                        .await;
                    return Ok(Vec::new());
                }
                let display_q = if !qname_trimmed.is_empty() {
                    qname_trimmed.to_string()
                } else {
                    quest_id.clone()
                };
                let qtype = quest_type
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Quest".into());
                self.record_player_quest_history(if is_completed {
                    format!("[COMPLETED {qtype}] '{display_q}' ({quest_id}, stage {stage}) @ {location_id}")
                } else {
                    format!("[ACTIVE {qtype}] '{display_q}' ({quest_id}, stage {stage}) @ {location_id}")
                });
                if is_completed {
                    let loc_name = self
                        .world_pack
                        .locations
                        .iter()
                        .find(|l| l.id == location_id)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| location_id.clone());
                    self.spawn_director_signal(consequence_engine::InboundWorldSignal {
                        signal_id: format!("sig_qdone_{quest_id}_{stage}"),
                        game_id: self.world_pack.game_id.clone(),
                        event_kind: "player_quest_completed".into(),
                        category: qtype.to_ascii_lowercase(),
                        location_id: location_id.clone(),
                        location_name: loc_name,
                        summary: format!(
                            "Player completed {qtype} '{display_q}' ({quest_id}) in {location_id}: {summary}"
                        ),
                        primary_actor_id: None,
                        primary_actor_name: None,
                        secondary_actor_id: None,
                        secondary_actor_name: None,
                        significance: 0.85,
                        game_time_hours,
                        metadata: std::collections::HashMap::new(),
                    });
                }
                let head = self.ensure_head(game_time_hours).await?;
                let (ev, mapped) = match self.world_pack.resolve_quest_event(
                    &quest_id,
                    stage,
                    &location_id,
                    game_time_hours,
                    witnesses.clone(),
                ) {
                    Some(mapped_ev) => {
                        self.debug_cb
                            .emit(
                                "quest:mapped_event",
                                serde_json::json!({
                                    "quest_id": quest_id,
                                    "stage": stage,
                                    "event_id": mapped_ev.id,
                                    "location_id": mapped_ev.location_id,
                                    "propagation_radius": mapped_ev.propagation_radius,
                                    "reputation_delta": mapped_ev.reputation_delta,
                                }),
                            )
                            .await;
                        (mapped_ev, true)
                    }
                    None => {
                        // M36-2 (journal#670, #675, INV-1): Unmapped private player quest stages
                        // (e.g. Bleak Falls Barrow) MUST be scoped to WitnessesOnly (never MaxHops(2))
                        // and phrased in-world without meta-game "Quest/stage" terminology.
                        let witness_count = witnesses.len();
                        let in_world_summary = if is_completed {
                            format!("Word of deeds completed around {display_q}")
                        } else {
                            format!("Matters unfolding around {display_q}")
                        };
                        self.debug_cb
                            .emit(
                                "quest:stage_scoped_witnesses_only",
                                serde_json::json!({
                                    "quest_id": quest_id,
                                    "display_name": display_q,
                                    "stage": stage,
                                    "witness_count": witness_count,
                                    "propagation_radius": "WitnessesOnly",
                                }),
                            )
                            .await;
                        (
                            WorldEvent {
                                id: format!("ev_quest_{quest_id}_{stage}"),
                                event_kind: "quest_stage".into(),
                                actor_id: "player".into(),
                                location_id,
                                game_time: game_time_hours,
                                summary: in_world_summary,
                                significance: if is_completed { 0.75 } else { 0.35 },
                                perception_radius_meters: 40.0,
                                perception_channel: PerceptionChannel::Sight,
                                propagation_radius: PropagationRadius::WitnessesOnly,
                                // M24-1 (#456): Only award heroic reputation when `is_completed == true`.
                                // Radiant shutdown/abort stages (stage 200/255 with is_completed == false)
                                // must NEVER award +15 rep or wipe outlaw status!
                                reputation_delta: if is_completed { 15.0 } else { 0.0 },
                                witnesses,
                                involved_factions: vec![],
                            },
                            false,
                        )
                    }
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    if mapped { "quest_mapped" } else { "quest_stage" },
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::RadiantBanterTriggered {
                npc_a,
                npc_b,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let banter = self
                    .orchestrator
                    .handle_radiant_banter(
                        &head,
                        &npc_a,
                        &npc_b,
                        &location_id,
                        &witnesses,
                        game_time_hours,
                    )
                    .await?;
                self.record_journal(
                    Some(banter.new_commit_id.clone()),
                    "radiant_banter",
                    format!(
                        "Banter {} <-> {} @ {} (shared {} gossip)",
                        npc_a, npc_b, location_id, banter.shared_gossip_count
                    ),
                    serde_json::to_value(&banter).unwrap_or_default(),
                );
                Ok(banter.commands)
            }
            GameEvent::SocialGossipTick { game_time_hours } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let (next, grants) = self
                    .orchestrator
                    .run_social_gossip_tick(&head, game_time_hours)
                    .await?;
                if !grants.is_empty() {
                    self.record_journal(
                        Some(next),
                        "social_gossip",
                        format!(
                            "Offline social gossip spread: {} new NPC grants",
                            grants.len()
                        ),
                        serde_json::to_value(&grants).unwrap_or_default(),
                    );
                }
                Ok(Vec::new())
            }
            GameEvent::PerceptionSnapshot {
                game_time_hours,
                location_id,
                is_interior,
                mut observations,
            } => {
                self.bump_game_time(game_time_hours);
                if self.rumor_propagation_mode == domain::RumorPropagationMode::DailyCron {
                    let prev_day = self.last_rumor_cron_day.load(Ordering::SeqCst);
                    if prev_day >= 0 && domain::game_day_index(game_time_hours) > prev_day {
                        let _ = self.run_daily_rumor_cron_if_needed(game_time_hours).await;
                    }
                }
                // M26-1 (journal#526): Resolve incoming live Actor RefIDs to canonical world_pack BaseIDs
                // so named NPCs inherit 100% of their seeded lore with zero blank duplicate KG nodes.
                for obs in &mut observations {
                    let canonical_id = self
                        .resolve_canonical_npc_id(
                            &obs.npc_id,
                            obs.base_form_id.as_deref(),
                            Some(&obs.npc_name),
                        )
                        .await;
                    if canonical_id != obs.npc_id {
                        obs.base_form_id = Some(canonical_id.clone());
                        obs.npc_id = canonical_id;
                    }
                }
                if let Ok(map) = self.npc_ref_to_canonical.lock() {
                    for obs in &mut observations {
                        for id in &mut obs.nearby_living_npcs {
                            let k = Self::normalize_form_id(id);
                            if let Some(c) = map.get(&k) {
                                *id = c.clone();
                            }
                        }
                        for id in &mut obs.nearby_dead_npcs {
                            let k = Self::normalize_form_id(id);
                            if let Some(c) = map.get(&k) {
                                *id = c.clone();
                            }
                        }
                    }
                }
                // M12B-1 (journal#258): Disambiguate generic/duplicate NPC names (e.g. "Whiterun Guard #707B")
                // before trigger evaluation, auto-registration, perception storage, and overlay streaming.
                let mut name_counts: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                for obs in &observations {
                    *name_counts
                        .entry(obs.npc_name.trim().to_ascii_lowercase())
                        .or_insert(0) += 1;
                }
                for obs in &mut observations {
                    let dup = name_counts
                        .get(&obs.npc_name.trim().to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0)
                        > 1;
                    obs.npc_name =
                        Self::disambiguate_npc_display_name(&obs.npc_name, &obs.npc_id, dup);
                }

                // Option B Layer 1 (journal#109, journal#110): Zero-LLM Sensory Trigger Engine.
                let triggers = self
                    .sensory_triggers
                    .lock()
                    .map(|mut eng| eng.evaluate_snapshot(&observations, game_time_hours))
                    .unwrap_or_default();

                // P-5 (journal#98): Ephemeral RAM-only update — strictly 0 KG commits!
                // M50-3 (journal#888): If sidecar hot-restarted while Skyrim SE was already live
                // in-world, auto-arm `ai_life` on the first live non-empty PerceptionSnapshot
                // (when player is alive) so `[WORLD]` HUD events & auto-registration resume immediately.
                let mut is_armed = self.ai_life.lock().map(|s| s.armed).unwrap_or(false);
                if !is_armed
                    && !observations.is_empty()
                    && self.connected_ws_clients() > 0
                {
                    if let Ok(head) = self.ensure_head(game_time_hours).await
                        && !self.kg.is_player_dead(&head).await.unwrap_or(false)
                    {
                        self.arm_life_loop("live_reconnect", &head).await;
                        is_armed = true;
                    }
                }
                if is_armed && !observations.is_empty() {
                    self.auto_register_observed_npcs(&observations, &location_id, game_time_hours)
                        .await;
                }
                // M14-1: Keep the active 5-NPC spawn-zone pool strictly scoped to current location_id
                // even if LocationEntered was missed during a fast-travel / teleport.
                let _ = self
                    .orchestrator
                    .live_perception()
                    .evict_outside_location(&location_id);
                let changed = self
                    .orchestrator
                    .live_perception()
                    .upsert_snapshot(observations);
                if !changed.is_empty() {
                    self.debug_cb
                        .emit(
                            "perception:updated",
                            serde_json::json!({
                                "game_time": game_time_hours,
                                "location_id": location_id,
                                "is_interior": is_interior,
                                "changed_count": changed.len(),
                                "observations": changed,
                            }),
                        )
                        .await;
                    // M12-1 / M12B-1 / journal#282: Stream human-readable [SAW] and [HEARD] perception
                    // transitions. Prioritize weapon-drawn / sneaking / combat visibility (up to 12 NPCs)
                    // and suppress noisy routine [HEARD] (faint_movement/footsteps) during high-signal
                    // weapon/sneak alerts so Skyrim's native top-left HUD queue is never flooded.
                    let has_high_signal = changed.iter().any(|o| {
                        o.player_weapon_drawn || o.player_is_sneaking || o.player_in_combat
                    });
                    let overlay_limit = if has_high_signal { 12 } else { 4 };
                    for obs in changed.iter().take(overlay_limit) {
                        if obs.can_see_player {
                            let mut tags = Vec::new();
                            if obs.player_weapon_drawn {
                                tags.push("weapon drawn");
                            }
                            if obs.player_is_sneaking {
                                tags.push("sneaking");
                            }
                            if obs.player_in_combat {
                                tags.push("in combat");
                            }
                            let extra = if tags.is_empty() {
                                String::new()
                            } else {
                                format!(" [{}]", tags.join(", "))
                            };
                            self.push_overlay_event(
                                "saw",
                                &obs.npc_name,
                                format!(
                                    "saw Player ({:.1}m){extra}",
                                    obs.distance_to_player_meters
                                ),
                                format!("det={} @ {}", obs.detection_level, obs.location_id),
                                game_time_hours,
                            )
                            .await;
                        }
                        let suppress_routine_heard = obs.player_weapon_drawn
                            || obs.player_is_sneaking
                            || obs.player_in_combat;
                        if !suppress_routine_heard
                            && (obs.can_hear_player || !obs.heard_signals.is_empty())
                        {
                            let sig_desc = obs
                                .heard_signals
                                .first()
                                .map(|s| format!("{} ({:.1}m)", s.signal_kind, s.distance_meters))
                                .unwrap_or_else(|| {
                                    format!("player nearby ({:.1}m)", obs.distance_to_player_meters)
                                });
                            self.push_overlay_event(
                                "heard",
                                &obs.npc_name,
                                format!("heard {sig_desc}"),
                                format!("@ {}", obs.location_id),
                                game_time_hours,
                            )
                            .await;
                        }
                    }
                }

                let mut reaction_cmds = Vec::new();
                for trig in &triggers {
                    self.debug_cb
                        .emit(
                            "sensory:trigger_fired",
                            serde_json::to_value(trig).unwrap_or_default(),
                        )
                        .await;
                    self.record_journal(
                        None,
                        "sensory_trigger",
                        trig.summary.clone(),
                        serde_json::to_value(trig).unwrap_or_default(),
                    );
                    self.push_overlay_event(
                        "trigger",
                        &trig.npc_name,
                        trig.summary.clone(),
                        format!("{:?}", trig.kind),
                        game_time_hours,
                    )
                    .await;
                    reaction_cmds.push(GameCommand::ShowNotification {
                        text: trig.summary.clone(),
                    });
                }

                // M18-2 (journal#271): Ephemeral-to-Long-Term Memory Consolidation.
                // Repeated low-severity triggers crossing threshold within the sliding window
                // promote into persistent Save-DAG KG memory + settlement reputation + HUD notice.
                if !triggers.is_empty() {
                    let promotions = self
                        .memory_consolidation
                        .lock()
                        .map(|mut eng| eng.record_triggers(&triggers, game_time_hours))
                        .unwrap_or_default();
                    for promo in promotions {
                        let Ok(Some(parent_commit)) = self.kg.head().await else {
                            continue;
                        };
                        let mut deltas = vec![
                            GraphDelta::UpsertNode(GraphNode {
                                id: promo.event.id.clone(),
                                kind: NodeKind::Event,
                                label: "Behavioral Pattern".into(),
                                summary: promo.event.summary.clone(),
                                game_time: promo.event.game_time,
                                metadata: std::collections::HashMap::new(),
                            }),
                            GraphDelta::RecordWorldEvent(promo.event.clone()),
                            GraphDelta::GrantAcl(AclGrant {
                                node_id: promo.event.id.clone(),
                                scope: AclScope::Location(promo.event.location_id.clone()),
                                known_since_game_time: promo.event.game_time,
                                certainty: 1.0,
                                distortion_note: None,
                                provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                            }),
                        ];
                        for w_id in &promo.event.witnesses {
                            deltas.push(GraphDelta::GrantAcl(AclGrant {
                                node_id: promo.event.id.clone(),
                                scope: AclScope::Npc(w_id.clone()),
                                known_since_game_time: promo.event.game_time,
                                certainty: 1.0,
                                distortion_note: None,
                                provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                            }));
                            deltas.push(GraphDelta::UpdateRelationship(domain::RelationshipDelta {
                                npc_id: w_id.clone(),
                                delta: (promo.settlement_reputation_delta * 0.5).clamp(-15.0, 15.0),
                                add_trait: None,
                                reason: promo.event.summary.clone(),
                            }));
                        }
                        if let Ok(new_commit) = self
                            .kg
                            .append_commit(
                                &parent_commit,
                                game_time_hours,
                                format!(
                                    "Consolidated behavioral pattern ({:?}) @ {}",
                                    promo.pattern_kind, promo.event.location_id
                                ),
                                None,
                                deltas,
                            )
                            .await
                        {
                            let payload = serde_json::json!({
                                "commit_id": new_commit,
                                "event_id": promo.event.id,
                                "location_id": promo.event.location_id,
                                "pattern_kind": format!("{:?}", promo.pattern_kind),
                                "count": promo.occurrence_count,
                                "witnesses": promo.event.witnesses,
                                "witness_names": promo.witness_names,
                                "reputation_delta": promo.settlement_reputation_delta,
                                "hud_notice": promo.hud_notice,
                            });
                            self.debug_cb.emit("memory:consolidated", payload.clone()).await;
                            self.record_journal(
                                Some(new_commit),
                                "memory_consolidated",
                                promo.hud_notice.clone(),
                                payload,
                            );
                            self.push_overlay_event(
                                "memory",
                                &promo.event.location_id,
                                promo.hud_notice.clone(),
                                format!(
                                    "reputation {:+.0} ({} incidents)",
                                    promo.settlement_reputation_delta, promo.occurrence_count
                                ),
                                game_time_hours,
                            )
                            .await;
                            let loc_name = self
                                .world_pack
                                .locations
                                .iter()
                                .find(|l| l.id == promo.event.location_id)
                                .map(|l| l.name.clone())
                                .unwrap_or_else(|| promo.event.location_id.clone());
                            self.spawn_director_signal(consequence_engine::InboundWorldSignal {
                                signal_id: format!("sig_consol_{}", promo.event.id),
                                game_id: self.world_pack.game_id.clone(),
                                event_kind: "behavioral_pattern_consolidated".into(),
                                category: "reputation".into(),
                                location_id: promo.event.location_id.clone(),
                                location_name: loc_name,
                                summary: promo.event.summary.clone(),
                                primary_actor_id: promo.event.witnesses.first().cloned(),
                                primary_actor_name: promo.witness_names.first().cloned(),
                                secondary_actor_id: None,
                                secondary_actor_name: None,
                                significance: 0.80,
                                game_time_hours,
                                metadata: std::collections::HashMap::new(),
                            });
                        }
                    }
                }
                Ok(reaction_cmds)
            }
            GameEvent::CommandAck {
                request_id,
                command,
                success,
                detail,
                data,
            } => {
                let rec = CommandAckRecord {
                    timestamp: Utc::now().to_rfc3339(),
                    request_id: request_id.clone(),
                    command: command.clone(),
                    success,
                    detail: detail.clone(),
                    data: data.clone(),
                };
                if let Ok(mut list) = self.recent_acks.lock() {
                    list.push(rec.clone());
                    if list.len() > 100 {
                        let excess = list.len() - 100;
                        list.drain(0..excess);
                    }
                }
                let _ = self.ack_tx.send(rec.clone());
                // M19-3: Bind spawned runtime FormIDs to semantic quest handles in QuestLifecycleEngine.
                if success && let Ok(mut ql) = self.quest_lifecycle.lock() {
                    if command == "spawn_courier_note" {
                        if let (Some(qid), Some(fid)) = (
                            data.get("quest_id").and_then(|v| v.as_str()),
                            data.get("note_form_id").and_then(|v| v.as_str()),
                        ) && !qid.is_empty()
                            && !fid.is_empty()
                        {
                            ql.bind_handle(qid, fid);
                        }
                    } else if command == "spawn_custom_item" {
                        if let (Some(iid), Some(fid)) = (
                            data.get("item_id").and_then(|v| v.as_str()),
                            data.get("form_id").and_then(|v| v.as_str()),
                        ) && !iid.is_empty()
                            && !fid.is_empty()
                        {
                            ql.bind_handle(iid, fid);
                        }
                    } else if command == "spawn_actor" {
                        if let Some(fid) = data.get("form_id").and_then(|v| v.as_str())
                            && !fid.is_empty()
                        {
                            if let Some(cname) = data.get("custom_name").and_then(|v| v.as_str())
                                && !cname.is_empty()
                            {
                                ql.bind_handle(cname, fid);
                            }
                            if !request_id.is_empty() {
                                ql.bind_handle(request_id.clone(), fid);
                            }
                        }
                    }
                }
                // M24-5 (#460, #462, #463): Emit dedicated telemetry callbacks on native quest/reward/escort acks.
                if success {
                    match command.as_str() {
                        "bind_native_quest_slot" => {
                            self.debug_cb
                                .emit(
                                    "native_quest:slot_started",
                                    serde_json::json!({
                                        "request_id": request_id,
                                        "detail": detail,
                                        "data": data,
                                    }),
                                )
                                .await;
                        }
                        "advance_native_quest_slot" => {
                            self.debug_cb
                                .emit(
                                    "native_quest:objective_updated",
                                    serde_json::json!({
                                        "request_id": request_id,
                                        "detail": detail,
                                        "data": data,
                                    }),
                                )
                                .await;
                        }
                        "grant_spell" | "grant_shout" | "grant_skill_xp" | "grant_perk_points" => {
                            self.debug_cb
                                .emit(
                                    "native_reward:applied",
                                    serde_json::json!({
                                        "request_id": request_id,
                                        "command": command,
                                        "detail": detail,
                                        "data": data,
                                    }),
                                )
                                .await;
                        }
                        "set_follow_player" => {
                            self.debug_cb
                                .emit(
                                    "escort:follow_toggled",
                                    serde_json::json!({
                                        "request_id": request_id,
                                        "detail": detail,
                                        "data": data,
                                    }),
                                )
                                .await;
                        }
                        _ => {}
                    }
                }
                self.debug_cb
                    .emit(
                        "game:command_ack",
                        serde_json::to_value(&rec).unwrap_or_default(),
                    )
                    .await;
                self.record_journal(
                    None,
                    "command_ack",
                    format!("CommandAck({command}, ok={success}): {detail}"),
                    serde_json::to_value(&rec).unwrap_or_default(),
                );
                Ok(Vec::new())
            }
            GameEvent::PlayerConsentResult {
                request_id,
                npc_id,
                accepted,
                item_form_id,
                amount,
            } => {
                let payload = serde_json::json!({
                    "request_id": request_id,
                    "npc_id": npc_id,
                    "accepted": accepted,
                    "item_form_id": item_form_id,
                    "amount": amount,
                });
                self.debug_cb
                    .emit("player:consent_result", payload.clone())
                    .await;
                self.record_journal(
                    None,
                    "player_consent_result",
                    format!(
                        "Player {} transfer of {}x {} to {}",
                        if accepted { "ACCEPTED" } else { "DECLINED" },
                        amount,
                        item_form_id,
                        npc_id
                    ),
                    payload,
                );
                Ok(Vec::new())
            }
            GameEvent::SetLlmModel { model } => {
                let active = self.orchestrator.set_active_model(model).await?;
                self.record_journal(
                    None,
                    "model_switched",
                    format!("Switched active OpenAI model to '{active}'"),
                    serde_json::json!({ "active_model": active }),
                );
                Ok(vec![GameCommand::ShowNotification {
                    text: format!("Skyrim AI: Active model switched to {active}"),
                }])
            }
            GameEvent::RequestAiCostMenu => {
                let snap = self.orchestrator.cost_tracker().snapshot();
                let req_id = format!("req_cost_{}", uuid::Uuid::new_v4().simple());
                let banter_cooldown_secs = self
                    .ai_life
                    .lock()
                    .map(|st| st.config.banter_cooldown_secs)
                    .unwrap_or(60);
                self.debug_cb
                    .emit(
                        "ui:cost_menu_opened",
                        serde_json::json!({
                            "request_id": req_id,
                            "active_model": snap.active_model,
                            "total_tokens": snap.total_tokens,
                            "estimated_usd": snap.estimated_usd,
                            "total_calls": snap.total_calls,
                            "banter_cooldown_secs": banter_cooldown_secs,
                        }),
                    )
                    .await;
                Ok(vec![GameCommand::ShowAiCostMenu {
                    request_id: req_id,
                    active_model: snap.active_model,
                    available_models: snap.available_models,
                    prompt_tokens: snap.prompt_tokens,
                    completion_tokens: snap.completion_tokens,
                    total_tokens: snap.total_tokens,
                    estimated_usd: snap.estimated_usd,
                    calls_count: snap.total_calls,
                    banter_cooldown_secs,
                }])
            }
            GameEvent::SetBanterInterval { seconds } => {
                let clamped = if seconds == 0 {
                    0
                } else {
                    seconds.clamp(15, 600)
                };
                if let Ok(mut st) = self.ai_life.lock() {
                    st.config.banter_cooldown_secs = clamped;
                }
                let label = if clamped == 0 {
                    "OFF".to_string()
                } else {
                    format!("every {clamped}s")
                };
                self.record_journal(
                    None,
                    "banter_interval_updated",
                    format!("Radiant NPC banter cadence set to {label}"),
                    serde_json::json!({ "banter_cooldown_secs": clamped }),
                );
                Ok(vec![GameCommand::ShowNotification {
                    text: format!("Skyrim AI: NPC banter cadence set to {label}"),
                }])
            }
            GameEvent::BookOpened {
                form_id,
                title,
                is_custom_courier_note,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                self.record_journal(
                    None,
                    "book_opened",
                    format!(
                        "Opened {} '{}' ({})",
                        if is_custom_courier_note { "AI Courier Letter" } else { "Book" },
                        title,
                        form_id
                    ),
                    serde_json::json!({
                        "form_id": form_id,
                        "title": title,
                        "is_custom_courier_note": is_custom_courier_note,
                        "game_time_hours": game_time_hours,
                    }),
                );
                // M35-4 (journal#652, #655, #659): Guarantee that opening EVERY AI courier
                // letter creates or advances a real native Skyrim quest in Menu -> Quests.
                if is_custom_courier_note && !lifecycle_handled {
                    let (arc_display, arc_key) = normalize_courier_arc_title(&title);
                    let is_ru = title.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
                    let player_loc = self
                        .world_loop_meta
                        .lock()
                        .ok()
                        .map(|m| m.player_location.clone())
                        .filter(|l| !l.is_empty())
                        .unwrap_or_else(|| "whiterun".into());

                    enum SlotAction {
                        Bind {
                            slot_index: u32,
                            quest_id: String,
                        },
                        Advance {
                            slot_index: u32,
                            quest_id: String,
                            stage_index: u32,
                        },
                        NoOp,
                    }

                    let action = if let Ok(mut slots) = self.courier_quest_slots.lock() {
                        if let Some((slot_idx, cur_stage, qid, last_title)) = slots.get_mut(&arc_key)
                        {
                            if *last_title == title {
                                SlotAction::NoOp
                            } else {
                                let next_stage = (*cur_stage + 10).min(50);
                                *cur_stage = next_stage;
                                *last_title = title.clone();
                                SlotAction::Advance {
                                    slot_index: *slot_idx,
                                    quest_id: qid.clone(),
                                    stage_index: next_stage,
                                }
                            }
                        } else {
                            let used: std::collections::HashSet<u32> =
                                slots.values().map(|v| v.0).collect();
                            let slot_index = (0u32..16)
                                .find(|s| !used.contains(s))
                                .unwrap_or((slots.len() as u32) % 16);
                            let quest_id = format!(
                                "courier_arc_{:02}_{}",
                                slot_index,
                                &uuid::Uuid::new_v4().simple().to_string()[..6]
                            );
                            slots.insert(
                                arc_key.clone(),
                                (slot_index, 10, quest_id.clone(), title.clone()),
                            );
                            SlotAction::Bind {
                                slot_index,
                                quest_id,
                            }
                        }
                    } else {
                        SlotAction::NoOp
                    };

                    match action {
                        SlotAction::Bind {
                            slot_index,
                            quest_id,
                        } => {
                            let objective_text = if is_ru {
                                format!("Разобраться с событиями: {arc_display}")
                            } else {
                                format!("Investigate: {arc_display}")
                            };
                            self.debug_cb
                                .emit(
                                    "quest:native_slot_bound_on_read",
                                    serde_json::json!({
                                        "quest_id": quest_id,
                                        "slot_index": slot_index,
                                        "arc_title": arc_display,
                                        "letter_title": title,
                                        "form_id": form_id,
                                        "target_location_id": player_loc,
                                    }),
                                )
                                .await;
                            return Ok(vec![GameCommand::BindNativeQuestSlot {
                                request_id: format!(
                                    "req_qbind_read_{}",
                                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                                ),
                                quest_id,
                                slot_index: slot_index as u8,
                                title: arc_display,
                                summary: title,
                                objective_text,
                                target_location_id: player_loc,
                            }]);
                        }
                        SlotAction::Advance {
                            slot_index,
                            quest_id,
                            stage_index,
                        } => {
                            let objective_text = if is_ru {
                                format!("Новые вести: {title}")
                            } else {
                                format!("New development: {title}")
                            };
                            self.debug_cb
                                .emit(
                                    "quest:native_slot_advanced_on_read",
                                    serde_json::json!({
                                        "quest_id": quest_id,
                                        "slot_index": slot_index,
                                        "stage_index": stage_index,
                                        "arc_title": arc_display,
                                        "letter_title": title,
                                        "form_id": form_id,
                                    }),
                                )
                                .await;
                            return Ok(vec![GameCommand::AdvanceNativeQuestSlot {
                                request_id: format!(
                                    "req_qadv_read_{}",
                                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                                ),
                                quest_id,
                                slot_index: slot_index as u8,
                                stage_index: stage_index as u16,
                                objective_text,
                            }]);
                        }
                        SlotAction::NoOp => {}
                    }
                }
                Ok(Vec::new())
            }
            GameEvent::ItemAcquired {
                actor_id,
                item_id,
                item_name,
                count,
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                self.record_journal(
                    None,
                    "item_acquired",
                    format!("{actor_id} acquired {count}x '{item_name}' ({item_id}) @ {location_id}"),
                    serde_json::json!({
                        "actor_id": actor_id,
                        "item_id": item_id,
                        "item_name": item_name,
                        "count": count,
                        "location_id": location_id,
                    }),
                );
                Ok(Vec::new())
            }
            GameEvent::ActorArrivedAtLocation {
                actor_id,
                actor_name,
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                self.record_journal(
                    None,
                    "actor_arrived",
                    format!("{actor_name} ({actor_id}) arrived at {location_id}"),
                    serde_json::json!({
                        "actor_id": actor_id,
                        "actor_name": actor_name,
                        "location_id": location_id,
                    }),
                );
                Ok(Vec::new())
            }
            GameEvent::QuestChoiceRecorded {
                quest_id,
                branch_id,
                summary,
                involved_npcs,
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let node_id = format!(
                    "qchoice_{}_{}",
                    quest_id,
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                );
                let mut witnesses: Vec<String> = Vec::with_capacity(involved_npcs.len());
                for p in &involved_npcs {
                    witnesses.push(self.resolve_canonical_npc_id(&p.npc_id, None, None).await);
                }

                let mut deltas = vec![
                    domain::GraphDelta::UpsertNode(domain::GraphNode {
                        id: node_id.clone(),
                        kind: domain::NodeKind::Event,
                        label: format!("Quest Choice: {quest_id} ({branch_id})"),
                        summary: summary.clone(),
                        game_time: game_time_hours,
                        metadata: std::collections::HashMap::from([
                            ("quest_id".into(), serde_json::json!(quest_id)),
                            ("branch_id".into(), serde_json::json!(branch_id)),
                            ("location_id".into(), serde_json::json!(location_id)),
                        ]),
                    }),
                    domain::GraphDelta::RecordWorldEvent(domain::WorldEvent {
                        id: node_id.clone(),
                        event_kind: format!("quest_choice_{branch_id}"),
                        actor_id: "player".into(),
                        location_id: location_id.clone(),
                        game_time: game_time_hours,
                        summary: summary.clone(),
                        significance: 0.65,
                        perception_radius_meters: 15.0,
                        perception_channel: domain::PerceptionChannel::Sight,
                        propagation_radius: domain::PropagationRadius::WitnessesOnly,
                        reputation_delta: 0.0,
                        witnesses: witnesses.clone(),
                        involved_factions: vec![],
                    }),
                ];

                let mut mood_updates: Vec<(String, i16, String)> = Vec::new();
                for (idx, p) in involved_npcs.iter().enumerate() {
                    let canonical_id = witnesses[idx].clone();
                    // Strict INV-1: ONLY directly involved participants receive [FACT] grant.
                    deltas.push(domain::GraphDelta::GrantAcl(domain::AclGrant {
                        node_id: node_id.clone(),
                        scope: domain::AclScope::Npc(canonical_id.clone()),
                        known_since_game_time: game_time_hours,
                        certainty: 1.0,
                        distortion_note: if p.personal_note.trim().is_empty() {
                            None
                        } else {
                            Some(p.personal_note.clone())
                        },
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }));
                    if p.mood_delta != 0 {
                        deltas.push(domain::GraphDelta::AdjustNpcMood {
                            npc_id: canonical_id.clone(),
                            delta: p.mood_delta,
                            reason: format!("Quest choice {quest_id}:{branch_id}"),
                        });
                        mood_updates.push((canonical_id.clone(), p.mood_delta, p.personal_note.clone()));
                    }
                    if p.relationship_delta.abs() > f32::EPSILON {
                        deltas.push(domain::GraphDelta::AdjustDirectedRelationship {
                            source_npc_id: canonical_id,
                            target_id: "player".into(),
                            delta: p.relationship_delta,
                            reason: format!("Quest choice {quest_id}:{branch_id}"),
                            game_time: game_time_hours,
                        });
                    }
                }

                let new_commit = self
                    .kg
                    .append_commit(
                        &head,
                        game_time_hours,
                        format!("QuestChoice: {quest_id} ({branch_id})"),
                        None,
                        deltas,
                    )
                    .await?;

                for (npc_id, delta, note) in mood_updates {
                    let new_score = self
                        .kg
                        .query_for_npc(&new_commit, &npc_id, game_time_hours)
                        .await
                        .ok()
                        .and_then(|v| v.npc_profile.map(|n| n.mood_score))
                        .unwrap_or(50);
                    self.debug_cb
                        .emit(
                            "npc:mood_updated",
                            serde_json::json!({
                                "npc_id": npc_id,
                                "delta": delta,
                                "mood_score": new_score,
                                "emotional_state": domain::describe_mood_qualitative(new_score),
                                "reason": note,
                            }),
                        )
                        .await;
                }
                self.debug_cb
                    .emit(
                        "epistemic:fact_vs_rumor_tagged",
                        serde_json::json!({
                            "node_id": node_id,
                            "quest_id": quest_id,
                            "branch_id": branch_id,
                            "fact_recipients": witnesses,
                            "tag": "FACT",
                            "rumor_recipients_initial": 0,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::PlayerJailEvent {
                kind,
                hold_id,
                bounty_paid,
                days_jailed,
                witnesses,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let mut canonical_witnesses = Vec::with_capacity(witnesses.len());
                for w in &witnesses {
                    canonical_witnesses.push(self.resolve_canonical_npc_id(w, None, None).await);
                }
                let (event_kind, rep_delta, summary) = match kind {
                    domain::protocol::JailEventKind::Jailed => (
                        "player_jailed",
                        -10.0f32,
                        format!("The player was arrested and locked in {hold_id} dungeon ({days_jailed} day(s))."),
                    ),
                    domain::protocol::JailEventKind::ServedTime => (
                        "player_served_sentence",
                        8.0f32,
                        format!("The player honestly served {days_jailed} day(s) in {hold_id} jail, paying their debt to the hold."),
                    ),
                    domain::protocol::JailEventKind::FinePaid => (
                        "player_paid_bounty",
                        5.0f32,
                        format!("The player paid a {bounty_paid}-septim bounty to clear their name in {hold_id}."),
                    ),
                    domain::protocol::JailEventKind::Escaped => (
                        "player_jail_escaped",
                        -20.0f32,
                        format!("The player broke out of {hold_id} prison and fled as a wanted fugitive!"),
                    ),
                };
                if kind == domain::protocol::JailEventKind::Escaped {
                    if let Ok(mut sim) = self.world_sim.lock() {
                        sim.record_external_impact(&hold_id, "jailbreak_fugitive_sighting");
                    }
                }
                let node_id = format!(
                    "jail_{}_{}",
                    event_kind,
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                );
                let mut deltas = vec![
                    domain::GraphDelta::UpsertNode(domain::GraphNode {
                        id: node_id.clone(),
                        kind: domain::NodeKind::Event,
                        label: format!("Hold Justice: {event_kind} @ {hold_id}"),
                        summary: summary.clone(),
                        game_time: game_time_hours,
                        metadata: std::collections::HashMap::from([
                            ("hold_id".into(), serde_json::json!(hold_id)),
                            ("jail_event_kind".into(), serde_json::json!(kind)),
                            ("bounty_paid".into(), serde_json::json!(bounty_paid)),
                            ("days_jailed".into(), serde_json::json!(days_jailed)),
                        ]),
                    }),
                    domain::GraphDelta::RecordWorldEvent(domain::WorldEvent {
                        id: node_id.clone(),
                        event_kind: event_kind.into(),
                        actor_id: "player".into(),
                        location_id: hold_id.clone(),
                        game_time: game_time_hours,
                        summary: summary.clone(),
                        significance: if kind == domain::protocol::JailEventKind::Escaped { 0.85 } else { 0.60 },
                        perception_radius_meters: 25.0,
                        perception_channel: domain::PerceptionChannel::Sight,
                        propagation_radius: domain::PropagationRadius::MaxHops(1),
                        reputation_delta: rep_delta,
                        witnesses: canonical_witnesses.clone(),
                        involved_factions: vec![hold_id.clone()],
                    }),
                ];
                for w in &canonical_witnesses {
                    deltas.push(domain::GraphDelta::GrantAcl(domain::AclGrant {
                        node_id: node_id.clone(),
                        scope: domain::AclScope::Npc(w.clone()),
                        known_since_game_time: game_time_hours,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }));
                }
                if canonical_witnesses.is_empty()
                    && matches!(
                        kind,
                        domain::protocol::JailEventKind::ServedTime
                            | domain::protocol::JailEventKind::FinePaid
                    )
                {
                    // Official hold court record when player pays fine or serves time honestly.
                    deltas.push(domain::GraphDelta::GrantAcl(domain::AclGrant {
                        node_id: node_id.clone(),
                        scope: domain::AclScope::Location(hold_id.clone()),
                        known_since_game_time: game_time_hours,
                        certainty: 0.9,
                        distortion_note: Some("Hold court ledger".into()),
                        provenance: Some(domain::EpistemicProvenance::RumorViaFaction {
                            faction_id: hold_id.clone(),
                        }),
                    }));
                }
                let new_commit = self
                    .kg
                    .append_commit(
                        &head,
                        game_time_hours,
                        format!("PlayerJailEvent: {event_kind} @ {hold_id}"),
                        None,
                        deltas,
                    )
                    .await?;
                self.debug_cb
                    .emit(
                        "crime:jail_event_recorded",
                        serde_json::json!({
                            "commit_id": new_commit,
                            "node_id": node_id,
                            "kind": kind,
                            "hold_id": hold_id,
                            "bounty_paid": bounty_paid,
                            "days_jailed": days_jailed,
                            "witnesses": canonical_witnesses,
                            "reputation_delta": rep_delta,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::BranchingChoiceSelected {
                npc_id: _,
                tree_id,
                node_id,
                choice_id,
                quest_hook_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                if self
                    .select_branching_choice(&tree_id, &node_id, &choice_id)
                    .await
                    .is_err()
                {
                    self.debug_cb
                        .emit(
                            "dialogue:branching_choice_selected",
                            serde_json::json!({
                                "tree_id": tree_id,
                                "node_id": node_id,
                                "choice_id": choice_id,
                                "next_node_id": serde_json::Value::Null,
                                "quest_hook_id": quest_hook_id,
                            }),
                        )
                        .await;
                }
                Ok(Vec::new())
            }
            GameEvent::WatchedActorCallback {
                plan_id,
                actor_id,
                event_kind,
                detail,
                distance_m,
                data,
                game_time_hours,
            } => {
                // Canonicalize live SKSE RefID (e.g. 0x000D16E1 -> 0x000C247E) so Rust graph watchers match cleanly (journal#1079).
                let canonical_actor_id = self.resolve_cached_canonical_id(&actor_id);
                let _ = self.watched_cb_tx.send(WatchedActorCallbackRecord {
                    plan_id: plan_id.clone(),
                    actor_id: canonical_actor_id.clone(),
                    event_kind,
                    detail: detail.clone(),
                    distance_m,
                    data: data.clone(),
                    game_time_hours,
                });
                self.debug_cb
                    .emit(
                        "action_graph:watched_callback_received",
                        serde_json::json!({
                            "plan_id": plan_id,
                            "actor_id": canonical_actor_id,
                            "raw_actor_id": actor_id,
                            "event_kind": event_kind.as_str(),
                            "detail": detail,
                            "distance_m": distance_m,
                            "data": data,
                            "game_time_hours": game_time_hours,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::ArtifactBoundTarget {
                artifact_id,
                target_actor_id,
                target_actor_name,
            } => {
                let canonical_target = self.resolve_cached_canonical_id(&target_actor_id);
                let bound = self
                    .artifact_store
                    .as_ref()
                    .and_then(|s| s.bind_artifact_target(&artifact_id, &canonical_target).ok())
                    .unwrap_or(false);
                self.debug_cb
                    .emit(
                        "artifact:target_bound",
                        serde_json::json!({
                            "artifact_id": artifact_id,
                            "target_actor_id": canonical_target,
                            "target_actor_name": target_actor_name,
                            "persisted": bound,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::ArtifactActivated {
                artifact_id,
                actor_id,
                trigger,
                detail,
            } => {
                self.debug_cb
                    .emit(
                        "artifact:activated",
                        serde_json::json!({
                            "artifact_id": artifact_id,
                            "actor_id": actor_id,
                            "trigger": trigger,
                            "detail": detail,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::NpcInventoryUpdated {
                npc_id,
                npc_name,
                items,
            } => {
                let canonical = self.resolve_cached_canonical_id(&npc_id);
                self.orchestrator
                    .live_perception()
                    .update_npc_inventory(&canonical, items.clone());
                if !canonical.eq_ignore_ascii_case(&npc_id) {
                    self.orchestrator
                        .live_perception()
                        .update_npc_inventory(&npc_id, items.clone());
                }
                self.debug_cb
                    .emit(
                        "inventory:updated",
                        serde_json::json!({
                            "npc_id": canonical,
                            "npc_name": npc_name,
                            "items_count": items.len(),
                            "items": items,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
            GameEvent::AuthoritySnapshotsUpdated { mut snapshots } => {
                for snap in &mut snapshots {
                    let canonical = self.resolve_cached_canonical_id(&snap.npc_id);
                    if !canonical.eq_ignore_ascii_case(&snap.npc_id) {
                        snap.npc_id = canonical;
                    }
                    for link in &mut snap.authority_links {
                        let resolved_target = self.resolve_cached_canonical_id(&link.target_actor_id);
                        if !resolved_target.eq_ignore_ascii_case(&link.target_actor_id) {
                            link.target_actor_id = resolved_target;
                        }
                    }
                }
                self.orchestrator
                    .live_perception()
                    .upsert_authority_snapshots(snapshots);
                Ok(Vec::new())
            }
            GameEvent::UiMenuStateChanged { menu_name, is_open } => {
                let clean = menu_name.trim().to_string();
                let open_now = if let Ok(mut set) = self.open_ui_menus.lock() {
                    if is_open {
                        set.insert(clean.clone());
                    } else {
                        set.remove(&clean);
                    }
                    set.iter().cloned().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                self.debug_cb
                    .emit(
                        "ui:menu_state_changed",
                        serde_json::json!({
                            "menu_name": clean,
                            "is_open": is_open,
                            "open_ui_menus": open_now,
                        }),
                    )
                    .await;
                Ok(Vec::new())
            }
        }
    }
}

/// Builds the WebSocket IPC router (`/ws/game`).
pub fn ws_router(runtime: Arc<SidecarRuntime>) -> Router {
    Router::new()
        .route("/ws/game", get(ws_upgrade_handler))
        .with_state(runtime)
}

async fn ws_upgrade_handler(
    ws: WebSocketUpgrade,
    State(runtime): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, runtime))
}

struct WsClientGuard {
    runtime: Arc<SidecarRuntime>,
}

impl Drop for WsClientGuard {
    fn drop(&mut self) {
        let prev = self.runtime.connected_clients.fetch_sub(1, Ordering::SeqCst);
        // M24-1 (#461): When the last game WS client disconnects, automatically disarm
        // world_sim_ticker & life_loop and seal/flush the active SQLite audit session.
        if prev == 1 {
            self.runtime.disarm_life_loop("ws_client_disconnected");
            let rt = Arc::clone(&self.runtime);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = rt.session_audit.seal_active_session().await;
                    rt.debug_cb
                        .emit(
                            "sidecar:sim_paused_on_disconnect",
                            serde_json::json!({
                                "reason": "ws_client_disconnected",
                                "connected_ws_clients": 0
                            }),
                        )
                        .await;
                });
            }
        }
    }
}

async fn handle_ws_connection(socket: WebSocket, runtime: Arc<SidecarRuntime>) {
    runtime.connected_clients.fetch_add(1, Ordering::SeqCst);
    let _guard = WsClientGuard {
        runtime: runtime.clone(),
    };
    let (mut sender, mut receiver) = socket.split();
    let mut outbound_rx = runtime.outbound_cmd_tx.subscribe();

    loop {
        tokio::select! {
            outbound = outbound_rx.recv() => {
                match outbound {
                    Ok(env) => {
                        if let Ok(json) = serde_json::to_string(&env)
                            && sender.send(Message::Text(json.into())).await.is_err()
                        {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
            inbound = receiver.next() => {
                let Some(Ok(msg)) = inbound else {
                    return;
                };
                let Message::Text(text) = msg else {
                    continue;
                };

                let parsed: Result<GameEvent, _> = serde_json::from_str::<Envelope<GameEvent>>(&text)
                    .map(|env| env.body)
                    .or_else(|_| serde_json::from_str::<GameEvent>(&text));

                let commands = match parsed {
                    Ok(ev) => match runtime.process_game_event(ev).await {
                        Ok(cmds) => cmds,
                        Err(err) => vec![GameCommand::ConsoleNotice {
                            text: format!("AI Core error: {err}"),
                        }],
                    },
                    Err(err) => vec![GameCommand::ConsoleNotice {
                        text: format!("AI Core invalid JSON: {err}"),
                    }],
                };

                for cmd in commands {
                    let env = Envelope::new(0.0, cmd);
                    if let Ok(json) = serde_json::to_string(&env)
                        && sender.send(Message::Text(json.into())).await.is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

// --- Env-gated Step-Debug Router (matches harness `debug_contract` OpenAPI 3.0.3 verbatim) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStatus {
    pub waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
}

pub struct DebugGateState {
    token: String,
    step_debug: bool,
    status: Mutex<DebugStatus>,
    notify: Notify,
}

impl DebugGateState {
    pub fn new(token: String, step_debug: bool) -> Self {
        Self {
            token,
            step_debug,
            status: Mutex::new(DebugStatus {
                waiting: false,
                instance: None,
                node: None,
            }),
            notify: Notify::new(),
        }
    }

    pub async fn pause_if_step_mode(&self, instance: &str, node: u32) {
        if !self.step_debug {
            return;
        }
        {
            let mut st = self.status.lock().unwrap();
            st.waiting = true;
            st.instance = Some(instance.to_string());
            st.node = Some(node);
        }
        self.notify.notified().await;
    }

    fn check_auth(&self, headers: &HeaderMap) -> bool {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .map(|t| t == self.token)
            .unwrap_or(false)
    }

    pub fn current_status(&self) -> DebugStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn approve(&self) -> Result<DebugStatus, DomainError> {
        let mut st = self.status.lock().unwrap();
        if !st.waiting {
            return Err(DomainError::ActionRejected("nothing is waiting".into()));
        }
        st.waiting = false;
        let out = st.clone();
        drop(st);
        self.notify.notify_one();
        Ok(out)
    }
}

/// Mounts `/debug/status` and `/debug/approve` ONLY when `debug_enabled == true` (MULTITOOL_DEBUG_MODE=1).
pub fn maybe_debug_router(gate: Arc<DebugGateState>, debug_enabled: bool) -> Router {
    if !debug_enabled {
        return Router::new();
    }
    Router::new()
        .route("/debug/status", get(debug_status_handler))
        .route("/debug/approve", post(debug_approve_handler))
        .with_state(gate)
}

async fn debug_status_handler(
    headers: HeaderMap,
    State(gate): State<Arc<DebugGateState>>,
) -> impl IntoResponse {
    if !gate.check_auth(&headers) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "unauthorized" })))
            .into_response();
    }
    (StatusCode::OK, Json(gate.current_status())).into_response()
}

async fn debug_approve_handler(
    headers: HeaderMap,
    State(gate): State<Arc<DebugGateState>>,
) -> impl IntoResponse {
    if !gate.check_auth(&headers) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "unauthorized" })))
            .into_response();
    }
    match gate.approve() {
        Ok(st) => (StatusCode::OK, Json(st)).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "nothing is waiting" })),
        )
            .into_response(),
    }
}

/// Outcome of awaiting physical NPC arrival on navmesh (`M52-2`, journal#921, #923).
#[derive(Debug, Clone, PartialEq)]
pub enum ApproachWaitOutcome {
    Arrived(String),
    WithinSpeechRange(f32),
    Failed(String),
    Interrupted(domain::InterruptReason),
    Timeout,
}

/// M51-3 / M52-2 (journal#909, #921, #923): Bridges the game-agnostic `ActionGraphRunner`
/// to `SidecarRuntime` with true physical arrival gating (`<= 2.0m` `CommandAck` or `<= 5.0m`
/// proximity unlock), parallel LLM+TTS pre-rendering during approach, and `MovementPace`.
struct SidecarActionExecutionAdapter<'a> {
    runtime: &'a SidecarRuntime,
    location_id: String,
    plan: domain::ActionGraphPlan,
    commit_id: String,
    last_approached_target: Mutex<Option<String>>,
    spawned_child_plans: Mutex<Vec<domain::ActionGraphPlan>>,
    pre_rendered_dialogues: Mutex<
        std::collections::HashMap<
            String,
            (
                domain::SocialVerificationOutcome,
                domain::DialogueOutcomeTag,
                Option<String>,
            ),
        >,
    >,
    /// Live graph-scoped `metadata` updated in-flight when `CraftCustomItem` / `TransferItem`
    /// mutates `crafted_artifacts` (M66-2, journal#1157).
    live_metadata: Mutex<serde_json::Value>,
}

#[async_trait::async_trait]
impl domain::ActionExecutionPort for SidecarActionExecutionAdapter<'_> {
    async fn on_step_checkpoint(&self, record: &domain::ActionPlanExecutionRecord) {
        let mut enriched = record.clone();
        if let Ok(meta_guard) = self.live_metadata.lock() {
            enriched.metadata = meta_guard.clone();
        }
        self.runtime.upsert_live_behavior_pipeline(enriched.clone());
        if let Some(ref store) = self.runtime.pipeline_store {
            let _ = store.save_action_pipeline(
                &self.plan,
                &enriched,
                &self.location_id,
                &self.commit_id,
            );
        }
        let last_node = record.executed_nodes.last();
        self.runtime
            .debug_cb
            .emit(
                "action_graph:step_checkpointed",
                serde_json::json!({
                    "plan_id": record.plan_id,
                    "actor_id": record.actor_id,
                    "status": format!("{:?}", record.status),
                    "active_node_id": record.active_node_id,
                    "executed_count": record.executed_nodes.len(),
                    "last_node_id": last_node.map(|n| n.node_id.as_str()),
                    "last_action_kind": last_node.map(|n| n.action_kind.as_str()),
                    "blackboard": record.bound_variables,
                }),
            )
            .await;
        if let Some(node_trace) = last_node {
            self.runtime
                .debug_cb
                .emit(
                    "action_graph:node_completed",
                    serde_json::json!({
                        "plan_id": record.plan_id,
                        "actor_id": record.actor_id,
                        "node_id": node_trace.node_id,
                        "action_kind": node_trace.action_kind,
                        "ok": node_trace.ok,
                        "detail": node_trace.detail,
                    }),
                )
                .await;
        }
    }

    async fn on_branch_evaluated(
        &self,
        plan_id: &str,
        node_id: &str,
        result: bool,
        next_node_id: &str,
    ) {
        self.runtime
            .debug_cb
            .emit(
                "action_graph:branch_evaluated",
                serde_json::json!({
                    "plan_id": plan_id,
                    "node_id": node_id,
                    "result": result,
                    "next_node_id": next_node_id,
                }),
            )
            .await;
    }

    async fn on_blackboard_updated(
        &self,
        plan_id: &str,
        node_id: &str,
        updated_vars: &std::collections::HashMap<String, String>,
    ) {
        self.runtime
            .debug_cb
            .emit(
                "action_graph:blackboard_updated",
                serde_json::json!({
                    "plan_id": plan_id,
                    "node_id": node_id,
                    "updated_vars": updated_vars,
                }),
            )
            .await;
    }
    async fn check_interrupt(&self, actor_id: &str) -> Option<domain::InterruptReason> {
        if let Some(obs) = self
            .runtime
            .orchestrator
            .live_perception()
            .get_fresh(&actor_id.to_string())
            && obs.npc_in_combat
        {
            return Some(domain::InterruptReason::CombatStarted);
        }
        if let Ok(head) = self.runtime.ensure_head(self.runtime.current_game_time()).await
            && let Ok(Some(npc)) = self.runtime.kg.get_npc(&head, &actor_id.to_string()).await
            && npc.is_dead
        {
            return Some(domain::InterruptReason::ActorDied);
        }
        None
    }

    async fn execute_node(
        &self,
        actor_id: &str,
        node_id: &str,
        action: &domain::ActionKind,
        _vars: &std::collections::HashMap<String, String>,
    ) -> domain::ActionStepResult {
        use domain::{ActionKind, ActionStepResult, DialogueOutcomeTag};
        let gt = self.runtime.current_game_time();
        match action {
            ActionKind::ApproachActor {
                target,
                stop_distance_m,
                pace,
            } => {
                let target_id = if target.eq_ignore_ascii_case("player") {
                    "player".to_string()
                } else {
                    match self
                        .runtime
                        .resolve_verification_target_npc(target, actor_id)
                        .await
                    {
                        Some((id, _)) => id,
                        None => {
                            return ActionStepResult::Failed {
                                reason: format!("target_not_found: {target}"),
                            };
                        }
                    }
                };
                // Speculative Parallel Lookahead (journal#1056, journal#1062):
                // If the immediate next node (`on_success`) is `TalkToNpc` targeting this same NPC,
                // start LLM generation + full TTS pre-synthesis concurrently WHILE walking so
                // dialogue plays instantaneously upon physical arrival with zero silence!
                let next_talk_lookahead = self
                    .plan
                    .nodes
                    .iter()
                    .find(|n| n.id == node_id)
                    .and_then(|n| n.on_ok.as_deref())
                    .and_then(|next_id| self.plan.nodes.iter().find(|n| n.id == next_id))
                    .and_then(|next_node| match &next_node.action {
                        ActionKind::TalkToNpc {
                            target: talk_target,
                            topic,
                            question,
                            max_turns,
                        } if talk_target.eq_ignore_ascii_case(&target_id)
                            || talk_target.eq_ignore_ascii_case(target) =>
                        {
                            Some((
                                next_node.id.clone(),
                                topic.clone(),
                                question.clone(),
                                *max_turns,
                            ))
                        }
                        _ => None,
                    });

                let req_id = format!("req_ag_app_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let ack_rx = self.runtime.subscribe_acks();
                self.runtime
                    .emit_watch_actors(
                        &self.plan.plan_id,
                        domain::WatchPhase::Approaching,
                        actor_id,
                        Some(&target_id),
                        self.plan
                            .next_responsible
                            .as_ref()
                            .map(|nr| nr.entity_id.as_str()),
                        false,
                    )
                    .await;
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::ApproachActor {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        target_actor_id: target_id.clone(),
                        walk_speed: pace.to_walk_run_percent(),
                        stop_distance_m: (*stop_distance_m).min(2.0),
                        pace: pace.as_str().to_string(),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    let approach_fut = self.runtime.wait_for_approach_arrival(
                        ack_rx,
                        &req_id,
                        actor_id,
                        &target_id,
                        2.5,
                        std::time::Duration::ZERO,
                    );
                    let wait_outcome = if let Some((next_talk_id, topic, question, lookahead_max_turns)) =
                        next_talk_lookahead
                        && !target_id.eq_ignore_ascii_case("player")
                    {
                        let head = self.runtime.ensure_head(gt).await.ok();
                        let witnesses: Vec<String> = self
                            .runtime
                            .select_economy_circle()
                            .into_iter()
                            .map(|c| c.npc_id)
                            .collect();
                        let actor_id_owned = actor_id.to_string();
                        let target_id_owned = target_id.clone();
                        let pre_fut = async {
                            if let Some(head_id) = head {
                                match self.runtime
                                    .orchestrator
                                    .run_npc_to_npc_dialogue_node_with_turns(
                                        &head_id,
                                        &actor_id_owned,
                                        &target_id_owned,
                                        &topic,
                                        &question,
                                        &self.location_id,
                                        &witnesses,
                                        gt,
                                        lookahead_max_turns,
                                    )
                                    .await
                                {
                                    Ok(res) => Some(res),
                                    Err(e) => {
                                        tracing::warn!(error = %e, "Lookahead dialogue pre-synthesis failed");
                                        let _ = self
                                            .runtime
                                            .debug_cb
                                            .emit(
                                                "action_graph:lookahead_error",
                                                serde_json::json!({
                                                    "actor_id": actor_id_owned,
                                                    "target_id": target_id_owned,
                                                    "error": e.to_string(),
                                                }),
                                            )
                                            .await;
                                        None
                                    }
                                }
                            } else {
                                None
                            }
                        };
                        let (app_out, pre_res) = tokio::join!(approach_fut, pre_fut);
                        let _ = self
                            .runtime
                            .debug_cb
                            .emit(
                                "action_graph:lookahead_done",
                                serde_json::json!({
                                    "actor_id": actor_id,
                                    "target_id": target_id,
                                    "pre_rendered": pre_res.is_some(),
                                    "approach_ok": matches!(
                                        app_out,
                                        ApproachWaitOutcome::Arrived(_) | ApproachWaitOutcome::WithinSpeechRange(_)
                                    ),
                                }),
                            )
                            .await;
                        if let Some(pre) = pre_res
                            && let Ok(mut cache) = self.pre_rendered_dialogues.lock()
                        {
                            cache.insert(next_talk_id, pre);
                        }
                        app_out
                    } else {
                        approach_fut.await
                    };
                    match wait_outcome
                    {
                        ApproachWaitOutcome::Arrived(msg) => {
                            if let Ok(mut g) = self.last_approached_target.lock() {
                                *g = Some(target_id.clone());
                            }
                            ActionStepResult::Ok {
                                outcome: None,
                                referred_npc: None,
                                detail: format!("arrived at {target_id}: {msg}"),
                            }
                        }
                        ApproachWaitOutcome::WithinSpeechRange(d) => {
                            if let Ok(mut g) = self.last_approached_target.lock() {
                                *g = Some(target_id.clone());
                            }
                            ActionStepResult::Ok {
                                outcome: None,
                                referred_npc: None,
                                detail: format!("closed within speech range ({d:.1}m <= 5.0m) of {target_id}"),
                            }
                        }
                        ApproachWaitOutcome::Failed(reason) => {
                            if reason.contains("target_unreachable") {
                                self.runtime
                                    .debug_cb
                                    .emit(
                                        "action_graph:target_unreachable",
                                        serde_json::json!({
                                            "plan_id": self.plan.plan_id,
                                            "actor_id": actor_id,
                                            "target_id": target_id,
                                            "reason": reason,
                                        }),
                                    )
                                    .await;
                            }
                            ActionStepResult::Failed { reason }
                        }
                        ApproachWaitOutcome::Interrupted(r) => ActionStepResult::Interrupted(r),
                        ApproachWaitOutcome::Timeout => {
                            ActionStepResult::Interrupted(domain::InterruptReason::NavmeshTimeout)
                        }
                    }
                } else {
                    if let Ok(mut g) = self.last_approached_target.lock() {
                        *g = Some(target_id.clone());
                    }
                    ActionStepResult::Ok {
                        outcome: None,
                        referred_npc: None,
                        detail: format!("dispatched approach_actor ({}) -> {target_id}", pace.as_str()),
                    }
                }
            }
            ActionKind::CallActorOver { target, pace } => {
                let Some((sub_id, sub_name)) = self
                    .runtime
                    .resolve_verification_target_npc(target, actor_id)
                    .await
                else {
                    return ActionStepResult::Failed {
                        reason: format!("subordinate_not_found: {target}"),
                    };
                };
                // Reuse ApproachActor with swapped roles so subordinate walks/runs over to caller!
                let req_id = format!("req_ag_call_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let ack_rx = self.runtime.subscribe_acks();
                self.runtime
                    .emit_watch_actors(
                        &self.plan.plan_id,
                        domain::WatchPhase::Approaching,
                        &sub_id,
                        Some(actor_id),
                        self.plan
                            .next_responsible
                            .as_ref()
                            .map(|nr| nr.entity_id.as_str()),
                        true,
                    )
                    .await;
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::ApproachActor {
                        request_id: req_id.clone(),
                        npc_id: sub_id.clone(),
                        target_actor_id: actor_id.to_string(),
                        walk_speed: pace.to_walk_run_percent(),
                        stop_distance_m: 1.8,
                        pace: pace.as_str().to_string(),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    match self
                        .runtime
                        .wait_for_approach_arrival(
                            ack_rx,
                            &req_id,
                            &sub_id,
                            actor_id,
                            5.0,
                            std::time::Duration::ZERO,
                        )
                        .await
                    {
                        ApproachWaitOutcome::Arrived(_)
                        | ApproachWaitOutcome::WithinSpeechRange(_) => {
                            if let Ok(mut g) = self.last_approached_target.lock() {
                                *g = Some(sub_id.clone());
                            }
                        }
                        ApproachWaitOutcome::Failed(reason) => {
                            return ActionStepResult::Failed { reason };
                        }
                        ApproachWaitOutcome::Interrupted(r) => {
                            return ActionStepResult::Interrupted(r);
                        }
                        ApproachWaitOutcome::Timeout => {
                            return ActionStepResult::Interrupted(
                                domain::InterruptReason::NavmeshTimeout,
                            );
                        }
                    }
                }
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("called {sub_name} ({sub_id}) over to {actor_id}"),
                }
            }
            ActionKind::TalkToNpc {
                target,
                topic,
                question,
                max_turns,
            } => {
                let Some((target_id, target_name)) = self
                    .runtime
                    .resolve_verification_target_npc(target, actor_id)
                    .await
                else {
                    return ActionStepResult::Failed {
                        reason: format!("talk_target_not_found: {target}"),
                    };
                };
                let Ok(head) = self.runtime.ensure_head(gt).await else {
                    return ActionStepResult::Failed {
                        reason: "kg_head_unavailable".into(),
                    };
                };
                let witnesses: Vec<String> = self
                    .runtime
                    .select_economy_circle()
                    .into_iter()
                    .map(|c| c.npc_id)
                    .collect();

                // M52-2 (journal#921, #923): Auto-approach physical gate + parallel LLM/TTS pre-render!
                // If target was not just physically approached, walk/run over AND pre-render dialogue
                // concurrently via tokio::join!, strictly holding voice playback until arrival (<=5m/ack).
                let already_near = self
                    .last_approached_target
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .is_some_and(|prev| prev.eq_ignore_ascii_case(&target_id));
                let need_auto_approach = !already_near && self.runtime.connected_ws_clients() > 0;

                let pre_rendered = self
                    .pre_rendered_dialogues
                    .lock()
                    .ok()
                    .and_then(|mut cache| cache.remove(node_id));

                let dialogue_res = if let Some(pre) = pre_rendered {
                    Ok(pre)
                } else {
                    let actor_id_owned = actor_id.to_string();
                    let dialogue_fut = self
                        .runtime
                        .orchestrator
                        .run_npc_to_npc_dialogue_node_with_turns(
                            &head,
                            &actor_id_owned,
                            &target_id,
                            topic,
                            question,
                            &self.location_id,
                            &witnesses,
                            gt,
                            *max_turns,
                        );

                    if need_auto_approach {
                        let req_id =
                            format!("req_ag_auto_{}", &Uuid::new_v4().simple().to_string()[..8]);
                        let ack_rx = self.runtime.subscribe_acks();
                        self.runtime
                            .emit_watch_actors(
                                &self.plan.plan_id,
                                domain::WatchPhase::Approaching,
                                actor_id,
                                Some(&target_id),
                                self.plan
                                    .next_responsible
                                    .as_ref()
                                    .map(|nr| nr.entity_id.as_str()),
                                false,
                            )
                            .await;
                        let _ = self
                            .runtime
                            .push_game_command(GameCommand::ApproachActor {
                                request_id: req_id.clone(),
                                npc_id: actor_id.to_string(),
                                target_actor_id: target_id.clone(),
                                walk_speed: 1.0,
                                stop_distance_m: 1.8,
                                pace: "run".to_string(),
                            })
                            .await;
                        let approach_fut = self.runtime.wait_for_approach_arrival(
                            ack_rx,
                            &req_id,
                            actor_id,
                            &target_id,
                            2.5,
                            std::time::Duration::ZERO,
                        );
                        let (approach_res, dlg_res) = tokio::join!(approach_fut, dialogue_fut);
                        match approach_res {
                            ApproachWaitOutcome::Arrived(_)
                            | ApproachWaitOutcome::WithinSpeechRange(_) => {
                                if let Ok(mut g) = self.last_approached_target.lock() {
                                    *g = Some(target_id.clone());
                                }
                                dlg_res
                            }
                            ApproachWaitOutcome::Failed(reason) => {
                                return ActionStepResult::Failed { reason };
                            }
                            ApproachWaitOutcome::Interrupted(r) => {
                                return ActionStepResult::Interrupted(r);
                            }
                            ApproachWaitOutcome::Timeout => {
                                return ActionStepResult::Interrupted(
                                    domain::InterruptReason::NavmeshTimeout,
                                );
                            }
                        }
                    } else {
                        dialogue_fut.await
                    }
                };

                match dialogue_res {
                    Ok((outcome, tag, referred)) => {
                        self.runtime
                            .emit_watch_actors(
                                &self.plan.plan_id,
                                domain::WatchPhase::Communicating,
                                actor_id,
                                Some(&target_id),
                                self.plan
                                    .next_responsible
                                    .as_ref()
                                    .map(|nr| nr.entity_id.as_str()),
                                false,
                            )
                            .await;
                        let mut ack_rx = self.runtime.subscribe_acks();
                        let mut watched_rx = self.runtime.subscribe_watched_callbacks();
                        let actor_canon = self.runtime.resolve_cached_canonical_id(actor_id);
                        let target_canon = self.runtime.resolve_cached_canonical_id(&target_id);
                        let mut pending_audio_ids: std::collections::HashSet<String> =
                            std::collections::HashSet::new();
                        let mut total_audio_ms: u64 = 0;
                        for cmd in &outcome.spoken_commands {
                            match cmd {
                                GameCommand::NpcSpeakAmbient {
                                    request_id,
                                    audio_path,
                                    duration_ms,
                                    ..
                                } => {
                                    total_audio_ms =
                                        total_audio_ms.saturating_add((*duration_ms).max(2500));
                                    if audio_path.is_some() && !request_id.is_empty() {
                                        pending_audio_ids.insert(request_id.clone());
                                    }
                                }
                                GameCommand::NpcSpeak { duration_ms, .. } => {
                                    total_audio_ms =
                                        total_audio_ms.saturating_add((*duration_ms).max(2500));
                                }
                                _ => {}
                            }
                            let _ = self.runtime.push_game_command(cmd.clone()).await;
                        }
                        for cmd in &outcome.target_commands {
                            let _ = self.runtime.push_game_command(cmd.clone()).await;
                        }
                        // Hold the pipeline until SKSE SpatialAudioPlayer emits real `audio_finished`
                        // acks for every spoken turn (journal#1064), falling back to a bounded safety
                        // deadline if the connected WS client is a test harness that does not emit audio acks.
                        if self.runtime.connected_ws_clients() > 0 && !pending_audio_ids.is_empty()
                        {
                            let safety_ms = total_audio_ms.saturating_add(15_000).clamp(8_000, 90_000);
                            let deadline = tokio::time::Instant::now()
                                + std::time::Duration::from_millis(safety_ms);
                            while !pending_audio_ids.is_empty() {
                                let now = tokio::time::Instant::now();
                                if now >= deadline {
                                    tracing::warn!(
                                        remaining = pending_audio_ids.len(),
                                        "TalkToNpc audio_finished wait hit safety cap"
                                    );
                                    break;
                                }
                                let remain = deadline - now;
                                tokio::select! {
                                    wcb = watched_rx.recv() => {
                                        if let Ok(ev) = wcb
                                            && (ev.actor_id.eq_ignore_ascii_case(actor_id)
                                                || ev.actor_id.eq_ignore_ascii_case(&actor_canon)
                                                || ev.actor_id.eq_ignore_ascii_case(&target_id)
                                                || ev.actor_id.eq_ignore_ascii_case(&target_canon))
                                        {
                                            match ev.event_kind {
                                                domain::WatchedActorEventKind::CombatStarted
                                                | domain::WatchedActorEventKind::Bleedout => {
                                                    self.runtime
                                                        .debug_cb
                                                        .emit(
                                                            "action_graph:paused_by_game_event",
                                                            serde_json::json!({
                                                                "plan_id": ev.plan_id,
                                                                "actor_id": ev.actor_id,
                                                                "event_kind": ev.event_kind.as_str(),
                                                                "reason": "combat_started_mid_dialogue",
                                                            }),
                                                        )
                                                        .await;
                                                    return ActionStepResult::Interrupted(
                                                        domain::InterruptReason::CombatStarted,
                                                    );
                                                }
                                                domain::WatchedActorEventKind::Died => {
                                                    self.runtime
                                                        .debug_cb
                                                        .emit(
                                                            "action_graph:paused_by_game_event",
                                                            serde_json::json!({
                                                                "plan_id": ev.plan_id,
                                                                "actor_id": ev.actor_id,
                                                                "event_kind": ev.event_kind.as_str(),
                                                                "reason": "actor_died_mid_dialogue",
                                                            }),
                                                        )
                                                        .await;
                                                    return ActionStepResult::Interrupted(
                                                        domain::InterruptReason::ActorDied,
                                                    );
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    ack = tokio::time::timeout(remain, ack_rx.recv()) => {
                                        match ack {
                                            Ok(Ok(rec))
                                                if rec.command == "audio_finished"
                                                    && pending_audio_ids.remove(&rec.request_id) => {}
                                            Ok(Ok(_)) => {}
                                            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                                            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                                            Err(_) => break,
                                        }
                                    }
                                }
                            }
                        } else if self.runtime.connected_ws_clients() > 0 && total_audio_ms > 0 {
                            let wait_ms = total_audio_ms.clamp(2500, 35_000);
                            tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                        }
                        // M59-4: Capture any cascaded `execute_action_pipeline` tool call emitted
                        // autonomously by the target NPC during this conversation!
                        let next_depth = self.plan.cascade_depth.saturating_add(1);
                        if next_depth <= domain::DEFAULT_MAX_CASCADE_DEPTH {
                            for call in &outcome.target_tool_calls {
                                if call.name == domain::TOOL_EXECUTE_ACTION_PIPELINE {
                                    match domain::parse_action_graph_plan(
                                        &target_id,
                                        &call.arguments,
                                        next_depth,
                                    ) {
                                        Ok(child_plan) => {
                                            tracing::info!(
                                                parent_plan_id = %self.plan.plan_id,
                                                child_plan_id = %child_plan.plan_id,
                                                target_id = %target_id,
                                                cascade_depth = next_depth,
                                                nodes = child_plan.nodes.len(),
                                                "Queued cascaded child ActionGraphPlan from TalkToNpc"
                                            );
                                            if let Ok(mut g) = self.spawned_child_plans.lock() {
                                                g.push(child_plan);
                                            }
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                target_id = %target_id,
                                                error = %err,
                                                "Target NPC emitted invalid cascaded execute_action_pipeline"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        let mut talk_vars = std::collections::HashMap::new();
                        talk_vars.insert(
                            "$last_dialogue_summary".to_string(),
                            format!(
                                "{}: \"{}\" | {}: \"{}\"",
                                outcome.asker_name,
                                outcome.asker_question_line,
                                outcome.target_name,
                                outcome.target_reply_line
                            ),
                        );
                        ActionStepResult::OkWithVars {
                            outcome: Some(tag),
                            referred_npc: referred,
                            vars: talk_vars,
                            detail: format!("{target_name}: {}", outcome.target_reply_line),
                        }
                    }
                    Err(e) => ActionStepResult::Failed {
                        reason: format!("talk_to_npc_failed: {e}"),
                    },
                }
            }
            ActionKind::ConfrontPlayer { topic, tone, pace } => {
                // M52-2 (journal#921, #923): Walk/run back to player AND pre-render confrontation
                // concurrently; hold voice playback until arrival (<= 5.0m or CommandAck)!
                let req_id = format!("req_ag_conf_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::ApproachActor {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        target_actor_id: "player".to_string(),
                        walk_speed: pace.to_walk_run_percent(),
                        stop_distance_m: 1.8,
                        pace: pace.as_str().to_string(),
                    })
                    .await;

                let gen_fut = async {
                    if let Ok(head) = self.runtime.ensure_head(gt).await
                        && let Ok(Some(npc)) =
                            self.runtime.kg.get_npc(&head, &actor_id.to_string()).await
                    {
                        let scene = domain::SceneContext {
                            location_id: self.location_id.clone(),
                            weather: None,
                            game_time_hours: gt,
                            player_activity: Some("confronted by NPC after action pipeline".into()),
                            npc_activity: Some("confronting player".into()),
                            nearby_npcs: vec![],
                            nearby_items: vec![],
                        };
                        let protagonist_name = self.runtime.orchestrator.protagonist_display_name();
                        let prompt = format!(
                            "[You just walked back to {protagonist_name} to confront them ({tone} tone) about: {topic}. Deliver 1-2 sharp spoken sentences directly to {protagonist_name}. NEVER call them 'player' or 'игрок'.]"
                        );
                        if let Ok(out) = self
                            .runtime
                            .orchestrator
                            .handle_player_input(
                                &head,
                                &npc.id,
                                &prompt,
                                domain::InputMode::Speech,
                                &scene,
                            )
                            .await
                        {
                            return (out.reply_text, out.commands);
                        }
                    }
                    (topic.clone(), Vec::new())
                };

                let (line, cmds) = if self.runtime.connected_ws_clients() > 0 {
                    let approach_fut = self.runtime.wait_for_approach_arrival(
                        ack_rx,
                        &req_id,
                        actor_id,
                        "player",
                        5.0,
                        std::time::Duration::ZERO,
                    );
                    let (approach_res, generated) = tokio::join!(approach_fut, gen_fut);
                    match approach_res {
                        ApproachWaitOutcome::Arrived(_)
                        | ApproachWaitOutcome::WithinSpeechRange(_) => generated,
                        ApproachWaitOutcome::Failed(reason) => {
                            return ActionStepResult::Failed { reason };
                        }
                        ApproachWaitOutcome::Interrupted(r) => {
                            return ActionStepResult::Interrupted(r);
                        }
                        ApproachWaitOutcome::Timeout => {
                            return ActionStepResult::Interrupted(
                                domain::InterruptReason::NavmeshTimeout,
                            );
                        }
                    }
                } else {
                    gen_fut.await
                };

                for c in cmds {
                    let _ = self.runtime.push_game_command(c).await;
                }
                ActionStepResult::Ok {
                    outcome: Some(DialogueOutcomeTag::Neutral),
                    referred_npc: None,
                    detail: format!("confronted player: {line}"),
                }
            }
            ActionKind::ReportToAuthority {
                authority,
                offender,
                summary,
            } => {
                if let Some((auth_id, auth_name)) = self
                    .runtime
                    .resolve_verification_target_npc(authority, actor_id)
                    .await
                {
                    let req_id =
                        format!("req_ag_rep_{}", &Uuid::new_v4().simple().to_string()[..8]);
                    let ack_rx = self.runtime.subscribe_acks();
                    let _ = self
                        .runtime
                        .push_game_command(GameCommand::ApproachActor {
                            request_id: req_id.clone(),
                            npc_id: actor_id.to_string(),
                            target_actor_id: auth_id.clone(),
                            walk_speed: 1.0,
                            stop_distance_m: 1.8,
                            pace: "sprint".to_string(),
                        })
                        .await;
                    if self.runtime.connected_ws_clients() > 0 {
                        let _ = self
                            .runtime
                            .wait_for_approach_arrival(
                                ack_rx,
                                &req_id,
                                actor_id,
                                &auth_id,
                                5.0,
                                std::time::Duration::ZERO,
                            )
                            .await;
                    }
                    if !offender.trim().is_empty() {
                        let _ = self
                            .runtime
                            .push_game_command(GameCommand::ExecuteWorldAction {
                                request_id: format!(
                                    "req_ag_crime_{}",
                                    &Uuid::new_v4().simple().to_string()[..8]
                                ),
                                npc_id: actor_id.to_string(),
                                tool_name: "report_crime".into(),
                                args: serde_json::json!({
                                    "authority_id": auth_id,
                                    "offender": offender,
                                    "summary": summary,
                                }),
                            })
                            .await;
                    }
                    ActionStepResult::Ok {
                        outcome: Some(DialogueOutcomeTag::Confirmed),
                        referred_npc: None,
                        detail: format!("reported {offender} to {auth_name}"),
                    }
                } else {
                    ActionStepResult::Failed {
                        reason: format!("authority_not_found: {authority}"),
                    }
                }
            }
            ActionKind::FleeFrom {
                threat,
                distance_m,
                pace,
            } => {
                let threat_id = if threat.eq_ignore_ascii_case("player") {
                    "player".to_string()
                } else {
                    self.runtime
                        .resolve_verification_target_npc(threat, actor_id)
                        .await
                        .map(|(id, _)| id)
                        .unwrap_or_else(|| "player".to_string())
                };
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::FleeFromActor {
                        request_id: format!(
                            "req_ag_flee_{}",
                            &Uuid::new_v4().simple().to_string()[..8]
                        ),
                        npc_id: actor_id.to_string(),
                        threat_actor_id: threat_id.clone(),
                        distance_meters: *distance_m,
                        pace: pace.as_str().to_string(),
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("fled {distance_m:.0}m ({}) from {threat_id}", pace.as_str()),
                }
            }
            ActionKind::AttackTarget { target } => {
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::ExecuteWorldAction {
                        request_id: format!(
                            "req_ag_atk_{}",
                            &Uuid::new_v4().simple().to_string()[..8]
                        ),
                        npc_id: actor_id.to_string(),
                        tool_name: "attack_target".into(),
                        args: serde_json::json!({ "target": target }),
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: Some(DialogueOutcomeTag::Hostile),
                    referred_npc: None,
                    detail: format!("attacked {target}"),
                }
            }
            ActionKind::SpeakAmbient { line } => {
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::NpcSpeakAmbient {
                        request_id: format!(
                            "req_ag_say_{}",
                            &Uuid::new_v4().simple().to_string()[..8]
                        ),
                        npc_id: actor_id.to_string(),
                        npc_name: actor_id.to_string(),
                        text: line.clone(),
                        voice_profile: None,
                        audio_path: None,
                        duration_ms: ((line.chars().count() as u64) * 55).clamp(1600, 8000),
                        spatial_3d: true,
                        listener_npc_id: None,
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("spoke ambient: {line}"),
                }
            }
            ActionKind::ApproachObject {
                item_ref_id,
                item_name,
                stop_distance_m,
                pace,
            } => {
                // M54-3 (journal#934, #946): Physically walk/run to loose ground object and await CommandAck.
                let req_id = format!("req_ag_obj_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let mut ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::ApproachObject {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        item_ref_id: item_ref_id.clone(),
                        walk_speed: pace.to_walk_run_percent(),
                        stop_distance_m: *stop_distance_m,
                        pace: pace.as_str().to_string(),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    // Event-driven wait with ZERO fixed walk timeout (journal#1060):
                    // waits until SKSE sends approach_object ack, a watched combat/death/player event
                    // interrupts the actor, or the game client disconnects.
                    let mut watched_rx = self.runtime.subscribe_watched_callbacks();
                    let actor_canon = self.runtime.resolve_cached_canonical_id(actor_id);
                    let mut disconnect_poll =
                        tokio::time::interval(std::time::Duration::from_millis(500));
                    disconnect_poll
                        .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tokio::select! {
                            wcb = watched_rx.recv() => {
                                if let Ok(ev) = wcb
                                    && (ev.actor_id.eq_ignore_ascii_case(actor_id)
                                        || ev.actor_id.eq_ignore_ascii_case(&actor_canon))
                                {
                                    match ev.event_kind {
                                        domain::WatchedActorEventKind::CombatStarted
                                        | domain::WatchedActorEventKind::Bleedout => {
                                            return ActionStepResult::Interrupted(
                                                domain::InterruptReason::CombatStarted,
                                            );
                                        }
                                        domain::WatchedActorEventKind::Died => {
                                            return ActionStepResult::Interrupted(
                                                domain::InterruptReason::ActorDied,
                                            );
                                        }
                                        domain::WatchedActorEventKind::PlayerActivated => {
                                            return ActionStepResult::Interrupted(
                                                domain::InterruptReason::PlayerPreempted,
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            ack_res = ack_rx.recv() => {
                                match ack_res {
                                    Ok(ack)
                                        if ack.request_id == req_id
                                            && ack.command == "approach_object" =>
                                    {
                                        if ack.success {
                                            return ActionStepResult::Ok {
                                                outcome: None,
                                                referred_npc: None,
                                                detail: format!(
                                                    "arrived_at_object:{item_ref_id}({item_name}):{}",
                                                    ack.detail
                                                ),
                                            };
                                        } else {
                                            return ActionStepResult::Failed {
                                                reason: format!(
                                                    "approach_object_failed:{item_ref_id}:{}",
                                                    ack.detail
                                                ),
                                            };
                                        }
                                    }
                                    Ok(_)
                                    | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                        continue;
                                    }
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                        return ActionStepResult::Failed {
                                            reason: format!("approach_object_disconnected:{item_ref_id}"),
                                        };
                                    }
                                }
                            }
                            _ = disconnect_poll.tick() => {
                                if self.runtime.connected_ws_clients() == 0 {
                                    return ActionStepResult::Failed {
                                        reason: format!("approach_object_disconnected:{item_ref_id}"),
                                    };
                                }
                            }
                        }
                    }
                }
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!(
                        "dispatched approach_object({item_ref_id}, pace={})",
                        pace.as_str()
                    ),
                }
            }
            ActionKind::PickupItem {
                item_ref_id,
                item_name,
            } => {
                // M54-3 (journal#934, #946): Physically pick up loose ground item (SKSE enforces <= 2.5m reach).
                let req_id = format!("req_ag_pick_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let mut ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::PickupItem {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        item_ref_id: item_ref_id.clone(),
                        item_name: item_name.clone(),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match tokio::time::timeout_at(deadline, ack_rx.recv()).await {
                            Ok(Ok(ack))
                                if ack.request_id == req_id && ack.command == "pickup_item" =>
                            {
                                if ack.success {
                                    // Immediately evict the picked-up ground item from live perception
                                    // so an immediately following `scan_nearby_items` step doesn't re-match it
                                    // before the next 1500ms SKSE PerceptionPoller tick.
                                    self.runtime
                                        .orchestrator
                                        .live_perception()
                                        .remove_ground_item(item_ref_id);
                                    self.runtime
                                        .debug_cb
                                        .emit(
                                            "action_graph:item_picked_up",
                                            serde_json::json!({
                                                "actor_id": actor_id,
                                                "item_ref_id": item_ref_id,
                                                "item_name": item_name,
                                                "detail": ack.detail,
                                            }),
                                        )
                                        .await;
                                    return ActionStepResult::Ok {
                                        outcome: None,
                                        referred_npc: None,
                                        detail: format!(
                                            "picked_up:{item_ref_id}({item_name}):{}",
                                            ack.detail
                                        ),
                                    };
                                } else {
                                    return ActionStepResult::Failed {
                                        reason: format!(
                                            "pickup_item_failed:{item_ref_id}:{}",
                                            ack.detail
                                        ),
                                    };
                                }
                            }
                            Ok(Ok(_)) => continue,
                            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                                continue;
                            }
                            Ok(Err(_)) | Err(_) => {
                                return ActionStepResult::Failed {
                                    reason: format!("pickup_item_timeout:{item_ref_id}"),
                                };
                            }
                        }
                    }
                }
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("dispatched pickup_item({item_ref_id})"),
                }
            }
            ActionKind::ScanNearbyItems { query, radius_m } => {
                // M59-2 & M60 (journal#1033, #1038, #1057): Query live ground items from PerceptionStore:
                // - Interior cells (`is_interior == true`): scan the ENTIRE interior cell (no distance cutoff).
                // - Exteriors (`is_interior == false`): scan within `radius_m` (default 15.0m).
                // Expands common Russian item stems to English Skyrim names so localized queries match directly.
                let mut query_tokens: Vec<String> = query
                    .as_deref()
                    .map(|q| {
                        q.split(|c: char| c == '|' || c == ',' || c == ';' || c.is_whitespace())
                            .map(|t| t.trim().to_lowercase())
                            .filter(|t| !t.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let ru_to_en: &[(&str, &str)] = &[
                    ("капуст", "cabbage"),
                    ("рулет", "sweet roll"),
                    ("рулет", "sweetroll"),
                    ("пирог", "pie"),
                    ("тарелк", "plate"),
                    ("корзин", "basket"),
                    ("сапог", "boot"),
                    ("кубок", "goblet"),
                    ("вин", "wine"),
                    ("ведр", "bucket"),
                    ("хлеб", "bread"),
                    ("сыр", "cheese"),
                    ("яблок", "apple"),
                    ("книг", "book"),
                    ("записк", "note"),
                    ("меч", "sword"),
                    ("бутыл", "bottle"),
                    ("кружк", "tankard"),
                    ("миск", "bowl"),
                ];
                let mut extra_tokens = Vec::new();
                for tok in &query_tokens {
                    for &(ru_stem, en_word) in ru_to_en {
                        if tok.contains(ru_stem) {
                            extra_tokens.push(en_word.to_string());
                        }
                    }
                }
                query_tokens.extend(extra_tokens);

                let fresh_obs = self.runtime.orchestrator.live_perception().list_fresh();
                let is_interior = fresh_obs.iter().any(|o| o.is_interior);
                let max_r = if *radius_m > 0.5 { *radius_m } else { 15.0 };

                // Prioritize the acting NPC's own observation first so distances are relative to `actor_id`.
                let actor_canon = self.runtime.resolve_cached_canonical_id(actor_id);
                let mut ordered_obs = fresh_obs;
                ordered_obs.sort_by_key(|o| {
                    if o.npc_id.eq_ignore_ascii_case(actor_id)
                        || o.npc_id.eq_ignore_ascii_case(&actor_canon)
                    {
                        0u8
                    } else {
                        1u8
                    }
                });

                let mut all_in_scope: Vec<domain::NearbyGroundItem> = Vec::new();
                let mut candidates: Vec<domain::NearbyGroundItem> = Vec::new();
                let mut seen_refs = std::collections::HashSet::new();
                for obs in ordered_obs {
                    for item in obs.nearby_items {
                        if (is_interior || item.distance_meters <= max_r)
                            && seen_refs.insert(item.ref_id.clone())
                        {
                            let matched = if query_tokens.is_empty() {
                                true
                            } else {
                                let name_l = item.name.to_lowercase();
                                let kind_l = item.item_kind.to_lowercase();
                                let ref_l = item.ref_id.to_lowercase();
                                query_tokens.iter().any(|tok| {
                                    name_l.contains(tok)
                                        || kind_l.contains(tok)
                                        || ref_l.contains(tok)
                                })
                            };
                            if matched {
                                candidates.push(item.clone());
                            }
                            all_in_scope.push(item);
                        }
                    }
                }
                // If a localized query matched 0 English Skyrim item names while loose items exist in scope,
                // fall back to available loose items (prioritizing dynamically spawned 0xFF* clutter).
                if candidates.is_empty() && !all_in_scope.is_empty() {
                    candidates = all_in_scope;
                }
                candidates.sort_by(|a, b| {
                    let a_dyn = a.ref_id.to_ascii_lowercase().starts_with("0xff");
                    let b_dyn = b.ref_id.to_ascii_lowercase().starts_with("0xff");
                    b_dyn
                        .cmp(&a_dyn)
                        .then_with(|| {
                            a.distance_meters
                                .partial_cmp(&b.distance_meters)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });
                if let Some(best) = candidates.first() {
                    let mut out_vars = std::collections::HashMap::new();
                    out_vars.insert("found_item_ref_id".to_string(), best.ref_id.clone());
                    out_vars.insert("found_item_name".to_string(), best.name.clone());
                    out_vars.insert(
                        "found_item_count".to_string(),
                        candidates.len().to_string(),
                    );
                    ActionStepResult::OkWithVars {
                        outcome: None,
                        referred_npc: None,
                        vars: out_vars,
                        detail: format!(
                            "found {} item(s) [{}]; nearest={} ({}, {:.1}m)",
                            candidates.len(),
                            if is_interior { "full_interior_cell" } else { "exterior" },
                            best.name,
                            best.ref_id,
                            best.distance_meters
                        ),
                    }
                } else {
                    ActionStepResult::Ok {
                        outcome: None,
                        referred_npc: None,
                        detail: format!(
                            "no matching nearby items [{}] (query={:?})",
                            if is_interior {
                                "full_interior_cell".to_string()
                            } else {
                                format!("{:.1}m", max_r)
                            },
                            query
                        ),
                    }
                }
            }
            ActionKind::DropItem { item_name, count } => {
                let req_id = format!("req_ag_drop_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let mut ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::DropItem {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        item_name: item_name.clone(),
                        count: (*count).max(1),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match tokio::time::timeout_at(deadline, ack_rx.recv()).await {
                            Ok(Ok(ack))
                                if ack.request_id == req_id && ack.command == "drop_item" =>
                            {
                                if ack.success {
                                    self.runtime
                                        .debug_cb
                                        .emit(
                                            "action_graph:item_dropped",
                                            serde_json::json!({
                                                "actor_id": actor_id,
                                                "item_name": item_name,
                                                "count": (*count).max(1),
                                                "detail": ack.detail,
                                            }),
                                        )
                                        .await;
                                    return ActionStepResult::Ok {
                                        outcome: None,
                                        referred_npc: None,
                                        detail: format!("dropped:{item_name}:{}", ack.detail),
                                    };
                                } else {
                                    return ActionStepResult::Failed {
                                        reason: format!("drop_item_failed:{item_name}:{}", ack.detail),
                                    };
                                }
                            }
                            Ok(Ok(_)) => continue,
                            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                            Ok(Err(_)) | Err(_) => {
                                return ActionStepResult::Failed {
                                    reason: format!("drop_item_timeout:{item_name}"),
                                };
                            }
                        }
                    }
                }
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("dispatched drop_item({item_name}, count={count})"),
                }
            }
            ActionKind::OpenNpcInventory { mode } => {
                let req_id = format!("req_ag_inv_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let clean_mode = if mode.eq_ignore_ascii_case("container") {
                    "container".to_string()
                } else {
                    "gift".to_string()
                };
                self.runtime
                    .debug_cb
                    .emit(
                        "inventory:open_requested",
                        serde_json::json!({
                            "request_id": req_id,
                            "npc_id": actor_id,
                            "mode": clean_mode,
                        }),
                    )
                    .await;
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::OpenNpcInventory {
                        request_id: req_id,
                        npc_id: actor_id.to_string(),
                        mode: clean_mode.clone(),
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("opened_npc_inventory:{actor_id}:{clean_mode}"),
                }
            }
            ActionKind::CraftCustomItem {
                template_id,
                display_name,
                lore_description,
                triggers,
                effects,
                target_actor_id,
            } => {
                let catalog = domain::ArtifactCatalog::default_catalog();
                let actor_name = self
                    .runtime
                    .orchestrator
                    .live_perception()
                    .list_fresh()
                    .into_iter()
                    .find(|o| o.npc_id.eq_ignore_ascii_case(actor_id))
                    .map(|o| o.npc_name)
                    .unwrap_or_else(|| actor_id.to_string());
                let role = domain::npc_crafting_role(actor_id, &actor_name);
                let spec = domain::CraftCustomItemSpec {
                    template_id: template_id.clone(),
                    display_name: display_name.clone(),
                    lore_description: lore_description.clone(),
                    triggers: triggers.clone(),
                    effects: effects.clone(),
                    target_actor_id: target_actor_id.clone(),
                };
                let tpl = match domain::validate_craft_custom_item_against_catalog(
                    &catalog, role, &spec,
                ) {
                    Ok(t) => t,
                    Err(reason) => {
                        self.runtime
                            .debug_cb
                            .emit(
                                "artifact:validation_rejected",
                                serde_json::json!({
                                    "actor_id": actor_id,
                                    "template_id": template_id,
                                    "reason": reason,
                                }),
                            )
                            .await;
                        return ActionStepResult::Failed { reason };
                    }
                };
                let artifact_id = format!("art_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let effective_triggers = if triggers.is_empty() {
                    tpl.supported_triggers.clone()
                } else {
                    triggers.clone()
                };
                let linked_actor = effects
                    .iter()
                    .find_map(|e| match e {
                        domain::ArtifactEffectKind::RemoteNpcLink {
                            target_actor_id: t, ..
                        } => t.clone(),
                        _ => None,
                    })
                    .or_else(|| {
                        target_actor_id
                            .clone()
                            .filter(|t| !t.eq_ignore_ascii_case("player"))
                    });
                let charges = effects.iter().find_map(|e| match e {
                    domain::ArtifactEffectKind::RemoteNpcLink { charges: c, .. } => *c,
                    _ => None,
                });
                let created_at_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let instance = domain::ArtifactInstance {
                    artifact_id: artifact_id.clone(),
                    template_id: tpl.template_id.clone(),
                    display_name: display_name.clone(),
                    lore_description: lore_description.clone(),
                    creator_actor_id: actor_id.to_string(),
                    owner_actor_id: actor_id.to_string(),
                    linked_actor_id: linked_actor.clone(),
                    triggers: effective_triggers,
                    effects: effects.clone(),
                    non_hostile: tpl.non_hostile,
                    charges_remaining: charges,
                    created_at_ms,
                };
                if let Some(ref store) = self.runtime.artifact_store {
                    let _ = store.save_artifact(&instance);
                }
                let base_form_id =
                    SidecarRuntime::skyrim_artifact_base_form_id(&tpl.template_id).to_string();
                let req_id = format!("req_ag_craft_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let mut ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::SpawnCustomItem {
                        request_id: req_id.clone(),
                        item_id: artifact_id.clone(),
                        base_form_id: base_form_id.clone(),
                        custom_name: display_name.clone(),
                        lore_description: lore_description.clone(),
                        temper_health_mult: 1.0,
                        value_bonus: 0,
                        target_actor_id: Some(actor_id.to_string()),
                        near_actor_id: actor_id.to_string(),
                        no_random_enchantment: tpl.non_hostile,
                        supports_mark_target: instance.supports_mark_target(),
                        supports_hold_mic: instance.supports_hold_mic(),
                        linked_actor_id: linked_actor.clone(),
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match tokio::time::timeout_at(deadline, ack_rx.recv()).await {
                            Ok(Ok(ack))
                                if ack.request_id == req_id
                                    && ack.command == "spawn_custom_item" =>
                            {
                                if !ack.success {
                                    return ActionStepResult::Failed {
                                        reason: format!("craft_custom_item_failed:{}", ack.detail),
                                    };
                                }
                                break;
                            }
                            Ok(Ok(_)) => continue,
                            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                                continue
                            }
                            Ok(Err(_)) | Err(_) => {
                                return ActionStepResult::Failed {
                                    reason: format!("craft_custom_item_timeout:{display_name}"),
                                };
                            }
                        }
                    }
                }
                if let Ok(mut meta_guard) = self.live_metadata.lock() {
                    domain::append_crafted_artifact_to_metadata(&mut meta_guard, &instance);
                }
                // M70-1 (journal#1199): Sync newly crafted artifact into live NPC inventory cache
                // so `inspect_my_inventory` & `plan_action` immediately see it for late pickup!
                self.runtime
                    .orchestrator
                    .live_perception()
                    .upsert_owned_artifact_item(actor_id, &artifact_id, display_name);
                self.runtime
                    .debug_cb
                    .emit(
                        "action_graph:metadata_artifact_written_back",
                        serde_json::json!({
                            "plan_id": self.plan.plan_id,
                            "root_plan_id": self.plan.root_plan_id,
                            "artifact_id": artifact_id,
                            "display_name": display_name,
                            "template_id": tpl.template_id,
                            "owner_actor_id": actor_id,
                            "linked_actor_id": linked_actor,
                        }),
                    )
                    .await;
                self.runtime
                    .debug_cb
                    .emit(
                        "artifact:created",
                        serde_json::json!({
                            "artifact_id": artifact_id,
                            "template_id": tpl.template_id,
                            "base_form_id": base_form_id,
                            "display_name": display_name,
                            "creator_actor_id": actor_id,
                            "owner_actor_id": actor_id,
                            "linked_actor_id": linked_actor,
                            "non_hostile": tpl.non_hostile,
                        }),
                    )
                    .await;
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!(
                        "crafted_artifact:{artifact_id} ({display_name}, template={})",
                        tpl.template_id
                    ),
                }
            }
            ActionKind::TransferItem {
                target,
                item_name,
                count,
                direction,
            } => {
                let target_lower = target.trim().to_lowercase();
                let resolved_target = if target_lower == "player"
                    || target_lower == "игрок"
                    || target_lower == "путник"
                    || target_lower == "traveler"
                {
                    "player".to_string()
                } else {
                    self.runtime
                        .resolve_verification_target_npc(target, actor_id)
                        .await
                        .map(|(id, _)| id)
                        .unwrap_or_else(|| target.clone())
                };
                self.runtime
                    .debug_cb
                    .emit(
                        "action_graph:transfer_target_resolved",
                        serde_json::json!({
                            "plan_id": self.plan.plan_id,
                            "actor_id": actor_id,
                            "raw_target": target,
                            "resolved_target": resolved_target,
                            "item_name": item_name,
                            "direction": format!("{:?}", direction),
                        }),
                    )
                    .await;
                let dir_str = match direction {
                    domain::TransferDirection::Take | domain::TransferDirection::Request => "take",
                    domain::TransferDirection::Give => "give",
                };
                let from_owner = if dir_str == "take" {
                    resolved_target.as_str()
                } else {
                    actor_id
                };
                let to_owner = if dir_str == "take" {
                    actor_id
                } else {
                    resolved_target.as_str()
                };
                let matched_artifact_id: Option<String> = self
                    .runtime
                    .artifact_store
                    .as_ref()
                    .and_then(|s| s.list_artifacts_by_owner(from_owner).ok())
                    .and_then(|list| {
                        let q = item_name.trim().to_lowercase();
                        list.into_iter()
                            .find(|a| {
                                a.display_name.trim().to_lowercase() == q
                                    || a.artifact_id.eq_ignore_ascii_case(item_name.trim())
                            })
                            .map(|a| a.artifact_id)
                    });
                let req_id = format!("req_ag_xfer_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let mut ack_rx = self.runtime.subscribe_acks();
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::TransferItem {
                        request_id: req_id.clone(),
                        npc_id: actor_id.to_string(),
                        target_actor_id: resolved_target.clone(),
                        item_name: item_name.clone(),
                        count: (*count).max(1),
                        direction: dir_str.to_string(),
                        artifact_id: matched_artifact_id.clone(),
                        play_handover_anim: true,
                    })
                    .await;
                if self.runtime.connected_ws_clients() > 0 {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    loop {
                        match tokio::time::timeout_at(deadline, ack_rx.recv()).await {
                            Ok(Ok(ack))
                                if ack.request_id == req_id && ack.command == "transfer_item" =>
                            {
                                if ack.success {
                                    if let (Some(store), Some(aid)) =
                                        (&self.runtime.artifact_store, &matched_artifact_id)
                                    {
                                        let _ = store.update_artifact_owner(aid, to_owner);
                                        if let Ok(mut meta_guard) = self.live_metadata.lock() {
                                            domain::update_crafted_artifact_owner_in_metadata(
                                                &mut meta_guard,
                                                aid,
                                                to_owner,
                                            );
                                        }
                                        self.runtime
                                            .orchestrator
                                            .live_perception()
                                            .remove_owned_artifact_item(
                                                from_owner,
                                                Some(aid),
                                                item_name,
                                            );
                                        if !to_owner.eq_ignore_ascii_case("player") {
                                            self.runtime
                                                .orchestrator
                                                .live_perception()
                                                .upsert_owned_artifact_item(
                                                    to_owner, aid, item_name,
                                                );
                                        }
                                        self.runtime
                                            .debug_cb
                                            .emit(
                                                "artifact:transferred",
                                                serde_json::json!({
                                                    "artifact_id": aid,
                                                    "from_actor_id": from_owner,
                                                    "to_actor_id": to_owner,
                                                    "item_name": item_name,
                                                }),
                                            )
                                            .await;
                                    }
                                    self.runtime
                                        .debug_cb
                                        .emit(
                                            "action_graph:item_transferred",
                                            serde_json::json!({
                                                "actor_id": actor_id,
                                                "target_actor_id": resolved_target,
                                                "item_name": item_name,
                                                "count": (*count).max(1),
                                                "direction": dir_str,
                                                "detail": ack.detail,
                                            }),
                                        )
                                        .await;
                                    return ActionStepResult::Ok {
                                        outcome: None,
                                        referred_npc: None,
                                        detail: format!("transferred:{dir_str}:{item_name}:{}", ack.detail),
                                    };
                                } else {
                                    return ActionStepResult::Failed {
                                        reason: format!("transfer_item_failed:{item_name}:{}", ack.detail),
                                    };
                                }
                            }
                            Ok(Ok(_)) => continue,
                            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                            Ok(Err(_)) | Err(_) => {
                                return ActionStepResult::Failed {
                                    reason: format!("transfer_item_timeout:{item_name}"),
                                };
                            }
                        }
                    }
                }
                if let (Some(store), Some(aid)) =
                    (&self.runtime.artifact_store, &matched_artifact_id)
                {
                    let _ = store.update_artifact_owner(aid, to_owner);
                    if let Ok(mut meta_guard) = self.live_metadata.lock() {
                        domain::update_crafted_artifact_owner_in_metadata(
                            &mut meta_guard,
                            aid,
                            to_owner,
                        );
                    }
                    self.runtime
                        .orchestrator
                        .live_perception()
                        .remove_owned_artifact_item(from_owner, Some(aid), item_name);
                    if !to_owner.eq_ignore_ascii_case("player") {
                        self.runtime
                            .orchestrator
                            .live_perception()
                            .upsert_owned_artifact_item(to_owner, aid, item_name);
                    }
                    self.runtime
                        .debug_cb
                        .emit(
                            "artifact:transferred",
                            serde_json::json!({
                                "artifact_id": aid,
                                "from_actor_id": from_owner,
                                "to_actor_id": to_owner,
                                "item_name": item_name,
                            }),
                        )
                        .await;
                }
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("dispatched transfer_item({dir_str}, {item_name} -> {resolved_target})"),
                }
            }
            ActionKind::TransferCurrency {
                target,
                amount,
                direction,
            } => {
                let target_lower = target.trim().to_lowercase();
                let is_player = target_lower == "player" || target_lower == "игрок";
                let req_id = format!("req_ag_gold_{}", &Uuid::new_v4().simple().to_string()[..8]);
                if is_player && matches!(direction, domain::TransferDirection::Request | domain::TransferDirection::Take) {
                    let _ = self
                        .runtime
                        .push_game_command(GameCommand::RequestPlayerConsent {
                            request_id: req_id,
                            npc_id: actor_id.to_string(),
                            npc_name: actor_id.to_string(),
                            prompt: format!("Hand over {amount} gold?"),
                            amount: *amount as i32,
                            item_form_id: "0x0000000F".to_string(),
                        })
                        .await;
                    ActionStepResult::Ok {
                        outcome: None,
                        referred_npc: None,
                        detail: format!("requested {amount} gold from player"),
                    }
                } else {
                    let dir_str = if is_player {
                        "npc_to_player".to_string()
                    } else {
                        let resolved = self
                            .runtime
                            .resolve_verification_target_npc(actor_id, target)
                            .await
                            .map(|(id, _)| id)
                            .unwrap_or_else(|| target.clone());
                        format!("npc_to_npc:{resolved}")
                    };
                    let _ = self
                        .runtime
                        .push_game_command(GameCommand::TransferCurrency {
                            request_id: req_id,
                            npc_id: actor_id.to_string(),
                            npc_name: actor_id.to_string(),
                            amount: *amount as i32,
                            direction: dir_str.clone(),
                        })
                        .await;
                    ActionStepResult::Ok {
                        outcome: None,
                        referred_npc: None,
                        detail: format!("dispatched transfer_currency({amount}, {dir_str})"),
                    }
                }
            }
            ActionKind::BranchCondition { .. } => ActionStepResult::Ok {
                outcome: None,
                referred_npc: None,
                detail: "branch_condition evaluated by runner".to_string(),
            },
            ActionKind::WaitSeconds { seconds } => {
                let capped = (*seconds).min(5);
                tokio::time::sleep(std::time::Duration::from_millis((capped as u64) * 50)).await;
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: format!("waited {seconds}s"),
                }
            }
            ActionKind::RecruitCompanion { combat_ally } => {
                let req_id = format!("req_ag_comp_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let actor_name = self
                    .runtime
                    .world_pack
                    .npcs
                    .iter()
                    .find(|n| n.id.eq_ignore_ascii_case(actor_id))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| actor_id.to_string());
                if let Ok(mut set) = self.runtime.active_companions.lock() {
                    set.insert(actor_id.to_string());
                }
                self.runtime
                    .debug_cb
                    .emit(
                        "companion:recruited",
                        serde_json::json!({
                            "request_id": req_id,
                            "actor_id": actor_id,
                            "actor_name": actor_name,
                            "combat_ally": combat_ally,
                        }),
                    )
                    .await;
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::SetFollowPlayer {
                        request_id: req_id,
                        actor_id: actor_id.to_string(),
                        actor_name: actor_name.clone(),
                        enable: true,
                        destination_location_id: None,
                        activate_to_follow: false,
                        combat_ally: *combat_ally,
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: Some(domain::DialogueOutcomeTag::Confirmed),
                    referred_npc: None,
                    detail: format!("companion_recruited:{actor_id}:combat_ally={combat_ally}"),
                }
            }
            ActionKind::DismissCompanion => {
                let req_id = format!("req_ag_dism_{}", &Uuid::new_v4().simple().to_string()[..8]);
                let actor_name = self
                    .runtime
                    .world_pack
                    .npcs
                    .iter()
                    .find(|n| n.id.eq_ignore_ascii_case(actor_id))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| actor_id.to_string());
                if let Ok(mut set) = self.runtime.active_companions.lock() {
                    set.remove(actor_id);
                }
                self.runtime
                    .debug_cb
                    .emit(
                        "companion:dismissed",
                        serde_json::json!({
                            "request_id": req_id,
                            "actor_id": actor_id,
                            "actor_name": actor_name,
                        }),
                    )
                    .await;
                let _ = self
                    .runtime
                    .push_game_command(GameCommand::SetFollowPlayer {
                        request_id: req_id,
                        actor_id: actor_id.to_string(),
                        actor_name: actor_name.clone(),
                        enable: false,
                        destination_location_id: None,
                        activate_to_follow: false,
                        combat_ally: false,
                    })
                    .await;
                ActionStepResult::Ok {
                    outcome: Some(domain::DialogueOutcomeTag::Confirmed),
                    referred_npc: None,
                    detail: format!("companion_dismissed:{actor_id}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_kg_sqlite::SqliteKnowledgeGraph;
    use adapter_llm::MockLlmAdapter;
    use adapter_mcp_world::PortableWorldMcpAdapter;
    use adapter_tts::ProfileStubTtsAdapter;
    use domain::{GraphDistancePropagator, InputMode, SceneContext, WorldEvent};
    use std::path::PathBuf;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    fn load_world_pack() -> WorldPack {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn build_runtime() -> Arc<SidecarRuntime> {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        Arc::new(SidecarRuntime::new(wp, kg, orch, cb))
    }

    #[tokio::test]
    async fn ws_roundtrip_and_env_gated_debug_router_contract() {
        let runtime = build_runtime();

        // 1. Verify debug router is 404 when debug_enabled == false (production gate).
        let prod_app = ws_router(runtime.clone()).merge(maybe_debug_router(runtime.debug_gate.clone(), false));
        let prod_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let prod_addr = prod_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(prod_listener, prod_app).await.unwrap();
        });
        let client = reqwest::Client::new();
        let prod_resp = client
            .get(format!("http://{prod_addr}/debug/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(prod_resp.status(), StatusCode::NOT_FOUND);

        // 2. Launch debug-enabled server (MULTITOOL_DEBUG_MODE=1 equivalent).
        let debug_app = ws_router(runtime.clone()).merge(maybe_debug_router(runtime.debug_gate.clone(), true));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, debug_app).await.unwrap();
        });

        // Unauthorized -> 401
        let unauth = client
            .get(format!("http://{addr}/debug/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authorized -> 200 { waiting: false }
        let token = std::env::var("MULTITOOL_DEBUG_TOKEN").unwrap_or_else(|_| "dev-debug-token".into());
        let ok_status: DebugStatus = client
            .get(format!("http://{addr}/debug/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!ok_status.waiting);

        // Approve when nothing waiting -> 409
        let conflict = client
            .post(format!("http://{addr}/debug/approve"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        // 3. Full WebSocket round-trip: NewGame -> WorldEvent -> Save -> Load -> Utterance -> NpcSpeak + MCP!
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/game"))
            .await
            .unwrap();

        let send_ev = |ev: GameEvent| WsMsg::Text(serde_json::to_string(&Envelope::new(1.0, ev)).unwrap().into());

        ws.send(send_ev(GameEvent::SessionNewGame {
            game_id: "skyrim".into(),
            world_pack: "skyrim".into(),
        }))
        .await
        .unwrap();
        let _ack_new = ws.next().await.unwrap().unwrap();

        ws.send(send_ev(GameEvent::WorldEventOccurred(WorldEvent {
            id: "ev_ws_dragon".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "riverwood".into(),
            game_time: 2.0,
            summary: "Dragon defeated near Riverwood.".into(),
            significance: 1.0,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: 40.0,
            witnesses: vec!["0x0002BF9E".into()],
            involved_factions: vec![],
        })))
        .await
        .unwrap();

        ws.send(send_ev(GameEvent::SessionSave {
            save_name: "Save1_Riverwood".into(),
            game_time_hours: 2.0,
        }))
        .await
        .unwrap();
        let saved_commit = loop {
            let save_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let save_env: Envelope<GameCommand> = serde_json::from_str(&save_msg).unwrap();
            match save_env.body {
                GameCommand::SaveCommitAck { commit_id, .. } => break commit_id,
                GameCommand::DebugOverlayEvent { .. } => continue,
                other => panic!("expected SaveCommitAck, got {other:?}"),
            }
        };

        ws.send(send_ev(GameEvent::SessionLoad {
            commit_id: saved_commit,
            save_name: "Save1_Riverwood".into(),
            player_name: None,
        }))
        .await
        .unwrap();
        loop {
            let load_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let load_env: Envelope<GameCommand> = serde_json::from_str(&load_msg).unwrap();
            if matches!(load_env.body, GameCommand::DebugOverlayEvent { .. }) {
                continue;
            }
            break;
        }

        ws.send(send_ev(GameEvent::PlayerUtterance {
            npc_id: "0x0002BF9E".into(),
            text: "Can you spare some gold?".into(),
            mode: InputMode::Speech,
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: Some("Clear".into()),
                game_time_hours: 2.5,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec!["0x0002BF9E".into()],
                nearby_items: vec![],
            },
        }))
        .await
        .unwrap();

        let mut cmds = Vec::new();
        while cmds.len() < 2 {
            let msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
            let env: Envelope<GameCommand> = serde_json::from_str(&msg).unwrap();
            if matches!(env.body, GameCommand::DebugOverlayEvent { .. }) {
                continue;
            }
            cmds.push(env.body);
        }
        assert!(cmds.iter().any(|c| matches!(c, GameCommand::TransferCurrency { direction, .. } if direction == "npc_to_player")));
        assert!(cmds.iter().any(|c| matches!(c, GameCommand::NpcSpeak { npc_id, .. } if npc_id == "0x0002BF9E")));
    }

    #[tokio::test]
    async fn fix1_victim_only_combat_hit_stays_witnesses_only_while_bystander_hit_notifies_settlement() {
        let runtime = build_runtime();
        let _ = runtime
            .process_game_event(GameEvent::SessionNewGame {
                game_id: "skyrim".into(),
                world_pack: "skyrim".into(),
            })
            .await
            .unwrap();

        // (a) CombatHit against Ralof (0x0002BF9E) in riverwood with ZERO bystanders (witnesses: []).
        //     Hit 7 times to also verify it NEVER triggers settlement ReputationEscalation!
        for i in 0..7 {
            runtime
                .process_game_event(GameEvent::CombatHit {
                    attacker_id: "player".into(),
                    target_id: "0x0002BF9E".into(),
                    location_id: "riverwood".into(),
                    game_time_hours: 1.0 + i as f64 * 0.1,
                    witnesses: vec![],
                })
                .await
                .unwrap();
        }

        let head_private = runtime.kg.head().await.unwrap().unwrap();
        let full_private = runtime.kg.query_full(&head_private).await.unwrap();
        let blast_edges_private: Vec<_> = full_private
            .edges
            .iter()
            .filter(|e| e.relation == domain::EDGE_BLAST_RADIUS)
            .collect();
        assert!(
            blast_edges_private.is_empty(),
            "victim-only CombatHit must emit 0 settlement blast_radius edges"
        );
        assert!(
            runtime
                .kg
                .list_triggered_escalations(&head_private)
                .await
                .unwrap()
                .is_empty(),
            "victim-only CombatHit must not trigger settlement reputation escalation"
        );

        // Victim Ralof DOES know he was struck, and his personal rep dropped; local rep stays 0.0.
        let ralof_view = runtime
            .kg
            .query_for_npc(&head_private, &"0x0002BF9E".into(), 2.0)
            .await
            .unwrap();
        assert!(ralof_view.nodes.iter().any(|n| n.label == "combat_hit"));
        let ralof_rep = ralof_view.reputation.as_ref().unwrap();
        assert!(ralof_rep.personal < 15.0);
        assert_eq!(ralof_rep.local, 0.0);

        // Alvor (0x00013482) in the SAME settlement (riverwood) knows NOTHING!
        let alvor_private = runtime
            .kg
            .query_for_npc(&head_private, &"0x00013482".into(), 2.0)
            .await
            .unwrap();
        assert!(!alvor_private.nodes.iter().any(|n| n.label == "combat_hit"));
        assert_eq!(alvor_private.reputation.as_ref().unwrap().local, 0.0);

        // (b) CombatHit against Ralof WITH a bystander witness (Hadvar 0x0002BFA2) -> MaxHops(0) notifies riverwood!
        runtime
            .process_game_event(GameEvent::CombatHit {
                attacker_id: "player".into(),
                target_id: "0x0002BF9E".into(),
                location_id: "riverwood".into(),
                game_time_hours: 3.0,
                witnesses: vec!["0x0002BFA2".into()],
            })
            .await
            .unwrap();

        let head_public = runtime.kg.head().await.unwrap().unwrap();
        let full_public = runtime.kg.query_full(&head_public).await.unwrap();
        assert!(
            full_public
                .edges
                .iter()
                .any(|e| e.relation == domain::EDGE_BLAST_RADIUS && e.to == "riverwood"),
            "bystander-witnessed CombatHit must link blast_radius edge to riverwood"
        );
        let alvor_public = runtime
            .kg
            .query_for_npc(&head_public, &"0x00013482".into(), 3.0)
            .await
            .unwrap();
        assert!(alvor_public.nodes.iter().any(|n| n.label == "combat_hit"));
        assert_eq!(alvor_public.reputation.as_ref().unwrap().local, -10.0);
    }

    #[tokio::test]
    async fn death1_actor_and_player_death_block_ai_and_revive_on_save_load() {
        let runtime = build_runtime();
        let _ = runtime
            .process_game_event(GameEvent::SessionNewGame {
                game_id: "skyrim".into(),
                world_pack: "skyrim".into(),
            })
            .await
            .unwrap();

        // Save before any deaths (so we can test DAG rollback revival).
        let save_cmds = runtime
            .process_game_event(GameEvent::SessionSave {
                save_name: "Save_BeforeDeath".into(),
                game_time_hours: 1.0,
            })
            .await
            .unwrap();
        let save_before_death = match &save_cmds[0] {
            GameCommand::SaveCommitAck { commit_id, .. } => commit_id.clone(),
            other => panic!("expected SaveCommitAck, got {other:?}"),
        };

        // 1. Kill Ralof (0x0002BF9E) -> marks is_dead=true in DAG, emits actor:died.
        runtime
            .process_game_event(GameEvent::ActorDeath {
                killer_id: "0xFF000D17".into(),
                victim_id: "0x0002BF9E".into(),
                victim_name: "Ralof".into(),
                location_id: "riverwood".into(),
                game_time_hours: 2.0,
                witnesses: vec!["0x00013482".into()],
            })
            .await
            .unwrap();

        let head_dead = runtime.kg.head().await.unwrap().unwrap();
        assert!(
            runtime
                .kg
                .get_npc(&head_dead, &"0x0002BF9E".into())
                .await
                .unwrap()
                .unwrap()
                .is_dead
        );

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 2.5,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };

        // All AI entrypoints targeting dead Ralof MUST be rejected (0 LLM calls, emits ai:blocked_dead_actor).
        assert!(matches!(
            runtime
                .process_game_event(GameEvent::NpcActivated {
                    npc_id: "0x0002BF9E".into(),
                    npc_name: "Ralof".into(),
                    scene: scene.clone(),
                })
                .await,
            Err(DomainError::ActionRejected(_))
        ));
        assert!(matches!(
            runtime
                .process_game_event(GameEvent::PlayerUtterance {
                    npc_id: "0x0002BF9E".into(),
                    text: "Are you still alive?".into(),
                    mode: InputMode::Speech,
                    scene: scene.clone(),
                })
                .await,
            Err(DomainError::ActionRejected(_))
        ));
        assert!(matches!(
            runtime
                .process_game_event(GameEvent::RadiantBanterTriggered {
                    npc_a: "0x00013482".into(),
                    npc_b: "0x0002BF9E".into(),
                    location_id: "riverwood".into(),
                    game_time_hours: 2.6,
                    witnesses: vec![],
                })
                .await,
            Err(DomainError::ActionRejected(_))
        ));

        // Gossip tick must NOT grant gossip to dead Ralof.
        runtime
            .process_game_event(GameEvent::PlayerUtterance {
                npc_id: "0x00013482".into(),
                text: "I promise to protect Riverwood!".into(),
                mode: InputMode::Speech,
                scene: scene.clone(),
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::SocialGossipTick {
                game_time_hours: 3.0,
            })
            .await
            .unwrap();
        let head_gossip = runtime.kg.head().await.unwrap().unwrap();
        let ralof_after_gossip = runtime
            .kg
            .query_for_npc(&head_gossip, &"0x0002BF9E".into(), 3.0)
            .await
            .unwrap();
        assert!(
            !ralof_after_gossip
                .nodes
                .iter()
                .any(|n| n.kind == NodeKind::Gossip),
            "dead NPC must never receive gossip"
        );

        // 2. Player dies -> emits player:died and blocks AI calls even to living Alvor!
        let p_cmds = runtime
            .process_game_event(GameEvent::PlayerDied {
                killer_id: "0xFF000D17".into(),
                location_id: "riverwood".into(),
                game_time_hours: 4.0,
            })
            .await
            .unwrap();
        assert!(p_cmds
            .iter()
            .any(|c| matches!(c, GameCommand::ConsoleNotice { text } if text.contains("player died"))));
        assert!(matches!(
            runtime
                .process_game_event(GameEvent::PlayerUtterance {
                    npc_id: "0x00013482".into(),
                    text: "Hello from beyond the grave".into(),
                    mode: InputMode::Speech,
                    scene: scene.clone(),
                })
                .await,
            Err(DomainError::ActionRejected(_))
        ));

        // 3. Load Save_BeforeDeath -> DAG checkout revives BOTH player and Ralof!
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: save_before_death,
                save_name: "Save_BeforeDeath".into(),
                player_name: None,
            })
            .await
            .unwrap();
        let head_revived = runtime.kg.head().await.unwrap().unwrap();
        assert!(!runtime.kg.is_player_dead(&head_revived).await.unwrap());
        assert!(
            !runtime
                .kg
                .get_npc(&head_revived, &"0x0002BF9E".into())
                .await
                .unwrap()
                .unwrap()
                .is_dead
        );
        let revived_cmds = runtime
            .process_game_event(GameEvent::PlayerUtterance {
                npc_id: "0x0002BF9E".into(),
                text: "Glad you made it!".into(),
                mode: InputMode::Speech,
                scene,
            })
            .await
            .unwrap();
        assert!(revived_cmds
            .iter()
            .any(|c| matches!(c, GameCommand::NpcSpeak { npc_id, .. } if npc_id == "0x0002BF9E")));
    }

    #[tokio::test]
    async fn live2_perception_zero_commits_orphan_load_fallback_and_dynamic_dead_npc_gate() {
        let runtime = build_runtime();

        runtime
            .process_game_event(GameEvent::SessionNewGame {
                game_id: "skyrim".into(),
                world_pack: "skyrim".into(),
            })
            .await
            .unwrap();
        let commits_before = runtime.kg.list_commits().await.unwrap().len();

        // 1. PerceptionSnapshot updates LivePerceptionStore with ZERO new KG commits!
        let obs = domain::NpcLiveAwareness {
            npc_id: "0x0002BF9E".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Ralof".into(),
            location_id: "helgen".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            distance_to_player_meters: 2.5,
                world_pos_meters: None,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![domain::SeenEntity {
                entity_id: "player".into(),
                label: "Player".into(),
                kind: "player".into(),
                distance_meters: 2.5,
                state_tags: vec!["weapon_drawn".into()],
            }],
            heard_signals: vec![],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            updated_game_time: 1.0,
            updated_wall_ms: 0,
        };
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 1.0,
                location_id: "helgen".into(),
                is_interior: true,
                observations: vec![obs],
            })
            .await
            .unwrap();
        assert_eq!(runtime.kg.list_commits().await.unwrap().len(), commits_before);
        assert!(runtime
            .orchestrator
            .live_perception()
            .get_fresh(&"0x0002BF9E".into())
            .is_some());

        // 2. Kill an unregistered dynamic NPC (0xFF000D17), then activate their corpse -> MUST be blocked!
        runtime
            .process_game_event(GameEvent::ActorDeath {
                killer_id: "0x0002BF9E".into(),
                victim_id: "0xFF000D17".into(),
                victim_name: "Imperial Soldier".into(),
                location_id: "helgen".into(),
                game_time_hours: 2.0,
                witnesses: vec!["0x0002BF9E".into()],
            })
            .await
            .unwrap();
        let act_res = runtime
            .process_game_event(GameEvent::NpcActivated {
                npc_id: "0xFF000D17".into(),
                npc_name: "Imperial Soldier".into(),
                scene: SceneContext {
                    location_id: "helgen".into(),
                    weather: None,
                    game_time_hours: 2.1,
                    player_activity: None,
                    npc_activity: None,
                    nearby_npcs: vec![],
                    nearby_items: vec![],
                },
            })
            .await;
        assert!(matches!(act_res, Err(DomainError::ActionRejected(_))));

        // 3. Orphan SessionLoad with unknown commit_id -> forks cleanly from root & clears perception!
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: "00000000-dead-beef-0000-000000000000".into(),
                save_name: "OldPreModSave".into(),
                player_name: None,
            })
            .await
            .unwrap();
        assert!(runtime
            .orchestrator
            .live_perception()
            .list_fresh()
            .is_empty());
        let head_after_fallback = runtime.kg.head().await.unwrap().unwrap();
        // On the clean fallback branch, 0xFF000D17 is NOT dead (no future-timeline leak)!
        assert!(runtime
            .kg
            .get_npc(&head_after_fallback, &"0xFF000D17".into())
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn dev1_ws_push_command_and_command_ack_roundtrip() {
        let runtime = build_runtime();
        let app = ws_router(runtime.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/game"))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(runtime.connected_ws_clients(), 1);

        // Push GameCommand::LoadSave asynchronously from sidecar -> mock Skyrim WS client receives it!
        let mut ack_rx = runtime.subscribe_acks();
        let pushed = runtime
            .push_game_command(GameCommand::LoadSave {
                request_id: "req_test_load_1".into(),
                save_name: "Save12_Whiterun".into(),
            })
            .await;
        assert_eq!(pushed, 1);

        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let text = frame.into_text().unwrap();
        let env: Envelope<GameCommand> = serde_json::from_str(&text).unwrap();
        assert!(matches!(
            env.body,
            GameCommand::LoadSave { ref request_id, ref save_name }
            if request_id == "req_test_load_1" && save_name == "Save12_Whiterun"
        ));

        // Mock Skyrim client replies with GameEvent::CommandAck -> sidecar emits game:command_ack!
        let ack_env = Envelope::new(
            12.0,
            GameEvent::CommandAck {
                request_id: "req_test_load_1".into(),
                command: "load_save".into(),
                success: true,
                detail: "Queued BGSSaveLoadManager::Load(Save12_Whiterun)".into(),
                data: serde_json::json!({ "save_name": "Save12_Whiterun" }),
            },
        );
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&ack_env).unwrap().into(),
        ))
        .await
        .unwrap();

        let ack = tokio::time::timeout(std::time::Duration::from_secs(2), ack_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ack.request_id, "req_test_load_1");
        assert!(ack.success);
        assert_eq!(runtime.recent_command_acks().len(), 1);
    }

    #[tokio::test]
    async fn dev5_transfer_currency_and_consent_result_roundtrip() {
        let runtime = build_runtime();
        let app = ws_router(runtime.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/game"))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // 1. Push RequestPlayerConsent -> mock client receives it
        let pushed = runtime
            .push_game_command(GameCommand::RequestPlayerConsent {
                request_id: "req_consent_1".into(),
                npc_id: "0x0001A66A".into(),
                npc_name: "Amren".into(),
                prompt: "Amren asks for 50 gold to buy a new sword. Accept?".into(),
                item_form_id: "0x0000000F".into(),
                amount: 50,
            })
            .await;
        assert_eq!(pushed, 1);

        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let env: Envelope<GameCommand> = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
        assert!(matches!(
            env.body,
            GameCommand::RequestPlayerConsent { amount: 50, .. }
        ));

        // 2. Mock client sends PlayerConsentResult -> sidecar records journal & emits player:consent_result
        let res_env = Envelope::new(
            12.0,
            GameEvent::PlayerConsentResult {
                request_id: "req_consent_1".into(),
                npc_id: "0x0001A66A".into(),
                accepted: true,
                item_form_id: "0x0000000F".into(),
                amount: 50,
            },
        );
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&res_env).unwrap().into(),
        ))
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        let journal = runtime.journal.lock().unwrap().clone();
        assert!(journal.iter().any(|e| e.kind == "player_consent_result" && e.summary.contains("ACCEPTED")));
    }

    #[tokio::test]
    async fn m4a1_sensory_triggers_emit_callback_and_zero_when_calm() {
        let runtime = build_runtime();
        let calm = domain::NpcLiveAwareness {
            npc_id: "0x0001A66A".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Amren".into(),
            location_id: "whiterun".into(),
            is_interior: false,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 50,
            distance_to_player_meters: 4.0,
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
            updated_game_time: 12.0,
            updated_wall_ms: 0,
        };

        let cmds0 = runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 12.0,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: vec![calm.clone()],
            })
            .await
            .unwrap();
        assert!(cmds0.is_empty());

        let mut drawn = calm;
        drawn.player_weapon_drawn = true;
        let cmds1 = runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 12.05,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: vec![drawn],
            })
            .await
            .unwrap();
        assert_eq!(cmds1.len(), 1);
        assert!(matches!(cmds1[0], GameCommand::ShowNotification { .. }));
        let journal = runtime.journal.lock().unwrap().clone();
        assert!(journal.iter().any(|e| e.kind == "sensory_trigger"));
    }

    #[tokio::test]
    async fn m6_1_cost_menu_and_model_switch_ws_roundtrip() {
        let runtime = build_runtime();
        let menu_cmds = runtime
            .process_game_event(GameEvent::RequestAiCostMenu)
            .await
            .unwrap();
        assert_eq!(menu_cmds.len(), 1);
        assert!(matches!(
            menu_cmds[0],
            GameCommand::ShowAiCostMenu {
                ref active_model,
                ..
            } if !active_model.is_empty()
        ));

        let switch_cmds = runtime
            .process_game_event(GameEvent::SetLlmModel {
                model: "gpt-4.1-mini".into(),
            })
            .await
            .unwrap();
        assert_eq!(switch_cmds.len(), 1);
        assert!(matches!(
            switch_cmds[0],
            GameCommand::ShowNotification { ref text } if text.contains("gpt-4.1-mini")
        ));
        assert_eq!(
            runtime.orchestrator.cost_tracker().active_model(),
            "gpt-4.1-mini"
        );
    }

    #[tokio::test]
    async fn m11_1_standalone_stalker2_world_pack_zero_skyrim_leaks() {
        let stalker_pack = Arc::new(domain::WorldPack {
            game_id: "stalker2".into(),
            name: "The Chornobyl Exclusion Zone".into(),
            version: "0.1.0".into(),
            locations: vec![
                domain::Location {
                    id: "zalissya".into(),
                    name: "Zalissya".into(),
                    tier: domain::SettlementTier::Town,
                },
                domain::Location {
                    id: "rostok".into(),
                    name: "Rostok".into(),
                    tier: domain::SettlementTier::MajorCity,
                },
                domain::Location {
                    id: "yaniv".into(),
                    name: "Yaniv Station".into(),
                    tier: domain::SettlementTier::Town,
                },
            ],
            roads: vec![
                domain::RoadEdge {
                    from: "zalissya".into(),
                    to: "rostok".into(),
                    travel_hours: 6.0,
                },
                domain::RoadEdge {
                    from: "rostok".into(),
                    to: "yaniv".into(),
                    travel_hours: 8.0,
                },
            ],
            factions: vec![
                domain::Faction {
                    id: "loners".into(),
                    name: "Free Stalkers".into(),
                    internal_spread_hours: 6.0,
                },
                domain::Faction {
                    id: "ward".into(),
                    name: "The Ward".into(),
                    internal_spread_hours: 3.0,
                },
            ],
            npcs: vec![
                domain::NpcProfile {
                    id: "stalker_gaffer".into(),
                    name: "Gaffer".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "zalissya".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["veteran".into(), "leader".into()],
                    base_lore: "Unofficial leader of Zalissya.".into(),
                    player_relationship: 0.2,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: "Survived three Emissions in the Lesser Zone.".into(),
                    motivations: vec!["Keep Zalissya safe".into()],
                    values_and_taboos: vec!["Never leave a stalker behind".into()],
                    speech_style: "Gruff, practical".into(),
                    social_links: vec![],
                    knowledge_boundaries: vec![],
                    quest_archetypes: vec![],
                    is_dead: false,
                    birthsign: None,

                    mood_score: 50,
                },
                domain::NpcProfile {
                    id: "stalker_barkeep".into(),
                    name: "Barkeep".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "rostok".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["trader".into(), "information_broker".into()],
                    base_lore: "Runs the 100 Rads Bar in Rostok.".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                    backstory: "Knows every rumor passing through Rostok.".into(),
                    motivations: vec!["Profit and stability".into()],
                    values_and_taboos: vec!["No shooting inside the bar".into()],
                    speech_style: "Measured, businesslike".into(),
                    social_links: vec![],
                    knowledge_boundaries: vec![],
                    quest_archetypes: vec![],
                    is_dead: false,
                    birthsign: None,

                    mood_score: 50,
                },
            ],
            global_lore: vec![domain::GraphNode {
                id: "lore_zone_emissions".into(),
                kind: domain::NodeKind::Lore,
                label: "Zone Emissions".into(),
                summary: "Periodic psychic energy storms that sweep the Exclusion Zone.".into(),
                game_time: 0.0,
                metadata: std::collections::HashMap::new(),
            }],
            supported_tools: vec![],
            quest_mappings: vec![],
        });
        stalker_pack.validate().expect("STALKER 2 WorldPack must validate cleanly");

        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(stalker_pack.clone())
                .with_debug_callback(debug_cb.clone()),
        );
        let root_cid = kg.init_from_world_pack(&stalker_pack, 0.0).await.unwrap();

        let propagator = Arc::new(GraphDistancePropagator);
        let llm = Arc::new(MockLlmAdapter);
        let tts = Arc::new(ProfileStubTtsAdapter);
        let mcp = Arc::new(PortableWorldMcpAdapter::new(
            stalker_pack.supported_tools.clone(),
        ));
        let orchestrator = Arc::new(
            AgentOrchestrator::new(
                stalker_pack.clone(),
                kg.clone(),
                propagator,
                llm,
                tts,
                mcp,
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let runtime = SidecarRuntime::new(stalker_pack.clone(), kg.clone(), orchestrator, debug_cb);

        // Emit cumulative positive deeds in Zalissya to cross Tier 2 (120.0) escalation.
        for i in 0..3 {
            runtime
                .process_game_event(GameEvent::WorldEventOccurred(WorldEvent {
                    id: format!("ev_zone_rescue_{i}"),
                    event_kind: "stalker_rescued".into(),
                    actor_id: "player".into(),
                    location_id: "zalissya".into(),
                    game_time: 1.0 + i as f64,
                    summary: format!("Skif rescued a trapped stalker squad near Zalissya (#{i})."),
                    significance: 0.9,
                    perception_radius_meters: 40.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(1),
                    reputation_delta: 45.0,
                    witnesses: vec!["stalker_gaffer".into()],
                    involved_factions: vec!["loners".into()],
                }))
                .await
                .unwrap();
        }

        // Advance time so rumors reach Rostok (6h travel).
        runtime
            .process_game_event(GameEvent::GameTimeAdvanced {
                new_game_time_hours: 12.0,
            })
            .await
            .unwrap();

        let head = kg.head().await.unwrap().unwrap();
        assert_ne!(head, root_cid);
        let barkeep_view = kg
            .query_for_npc(&head, &"stalker_barkeep".into(), 12.0)
            .await
            .unwrap();
        assert!(
            barkeep_view
                .nodes
                .iter()
                .any(|n| n.id.contains("ev_escalation_zalissya_t2")),
            "Barkeep in Rostok should hear Tier-2 escalation from Zalissya"
        );
        for node in &barkeep_view.nodes {
            let lower = format!("{} {}", node.label, node.summary).to_lowercase();
            assert!(
                !lower.contains("skyrim") && !lower.contains("holds"),
                "Non-Skyrim WorldPack leaked Skyrim terminology: {} — {}",
                node.label,
                node.summary
            );
        }
    }

    #[tokio::test]
    async fn m11_2_save_load_gated_economy_circle_ai_life_loop() {
        let runtime = build_runtime();

        // 1. Before SessionLoad (Main Menu): strictly disarmed -> 0 LLM calls.
        assert!(!runtime.ai_life_status().armed);
        let before_calls = runtime.orchestrator.cost_tracker().snapshot().total_calls;
        let pre_tick = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(!pre_tick.ran);
        assert_eq!(pre_tick.reason, "disarmed_until_save_load");
        assert_eq!(
            runtime.orchestrator.cost_tracker().snapshot().total_calls,
            before_calls,
            "Main Menu must make 0 LLM calls"
        );

        // 2. SessionLoad arms the AI Life Loop and emits life_loop:armed_on_save_load.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: "".into(),
                save_name: "Whiterun_Save01".into(),
                player_name: None,
            })
            .await
            .unwrap();
        assert!(runtime.ai_life_status().armed);
        assert_eq!(
            runtime.ai_life_status().active_save_name.as_deref(),
            Some("Whiterun_Save01")
        );

        // Emit a witnessed event in Whiterun so Economy Circle NPCs have an undigested event.
        runtime
            .process_game_event(GameEvent::WorldEventOccurred(WorldEvent {
                id: "ev_m11_2_dragon".into(),
                event_kind: "dragon_attack".into(),
                actor_id: "world_sim".into(),
                location_id: "whiterun".into(),
                game_time: 1.0,
                summary: "A dragon circled Dragonsreach and roared over Whiterun!".into(),
                significance: 0.95,
                perception_radius_meters: 50.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::Unbounded,
                reputation_delta: 0.0,
                witnesses: vec!["0x0001A677".into(), "0x00013BB9".into()],
                involved_factions: vec![],
            }))
            .await
            .unwrap();

        // 3. Feed 6 NPCs via PerceptionSnapshot: 3 within 20m, 3 outside (24m-35m).
        let make_obs = |id: &str, name: &str, dist: f32| domain::NpcLiveAwareness {
            npc_id: id.into(),
            base_form_id: None,
            voice_type: None,
            npc_name: name.into(),
            location_id: "whiterun".into(),
            is_interior: false,
            can_see_player: dist <= 20.0,
            can_hear_player: dist <= 18.0,
            detection_level: 50,
            distance_to_player_meters: dist,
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
            updated_game_time: 1.5,
            updated_wall_ms: 0,
        };
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 1.5,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: vec![
                    make_obs("0x0001A677", "Adrianne Avenicci", 4.0),
                    make_obs("0x00013BB9", "Ulfberth War-Bear", 7.5),
                    make_obs("0x000D3E79", "Dynamic Whiterun Guard", 15.0),
                    make_obs("0x0001A69A", "Distant NPC 1", 24.0),
                    make_obs("0x0001A69B", "Distant NPC 2", 29.0),
                    make_obs("0x0001A69C", "Distant NPC 3", 35.0),
                ],
            })
            .await
            .unwrap();

        let mut cap3 = AiLifeLoopConfig::default();
        cap3.economy_circle_max_npcs = 3;
        cap3.economy_circle_radius_m = 20.0;
        runtime.update_ai_life_config(cap3);

        let circle = runtime.select_economy_circle();
        assert_eq!(circle.len(), 3, "Economy circle must cap at max_nearby_npcs=3 within 20m");
        assert_eq!(circle[0].npc_id, "0x0001A677");
        assert_eq!(circle[1].npc_id, "0x00013BB9");
        assert_eq!(circle[2].npc_id, "0x000D3E79");

        // Verify dynamically encountered NPC was auto-registered into KG.
        let head = runtime.kg.head().await.unwrap().unwrap();
        assert!(
            runtime.kg.get_npc(&head, &"0x000D3E79".into()).await.unwrap().is_some(),
            "Nearby dynamic NPC must be auto-registered in KG"
        );

        // 4. Run AI Life Loop tick -> worldview synthesis + radiant banter between nearest 2 NPCs!
        let tick = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick.ran);
        assert_eq!(tick.economy_circle_npcs.len(), 3);
        assert!(tick.worldview_npc.is_some(), "Expected worldview synthesis for an economy circle NPC");
        assert_eq!(
            tick.banter_pair,
            Some(("0x0001A677".into(), "0x00013BB9".into())),
            "Expected radiant banter between the 2 nearest NPCs"
        );
        assert!(tick.banter_lines_count >= 2);
        assert!(tick.commands_pushed >= 2);

        // 5. PlayerDied disarms the AI Life Loop cleanly.
        runtime
            .process_game_event(GameEvent::PlayerDied {
                killer_id: "0xFF000123".into(),
                location_id: "whiterun".into(),
                game_time_hours: 4.0,
            })
            .await
            .unwrap();
        assert!(!runtime.ai_life_status().armed);
        let dead_tick = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(!dead_tick.ran);
    }

    #[tokio::test]
    async fn m12_1_live_ai_overlay_event_stream_and_ten_npc_circle() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Default Economy Circle is 5 active spawn-zone agents (M14-1), expandable to 10 via config.
        let mut cfg = runtime.ai_life_status().config;
        assert_eq!(cfg.economy_circle_max_npcs, 5);
        assert!((cfg.economy_circle_radius_m - 25.0).abs() < 0.01);
        cfg.economy_circle_max_npcs = 10;
        runtime.update_ai_life_config(cfg);

        // 2. Arm on SessionLoad -> pushes [life] overlay event.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: "".into(),
                save_name: "Whiterun_10NPC_Test".into(),
                player_name: None,
            })
            .await
            .unwrap();

        // Emit a witnessed event in Whiterun so worldview synthesis triggers.
        runtime
            .process_game_event(GameEvent::WorldEventOccurred(WorldEvent {
                id: "ev_m12_dragon".into(),
                event_kind: "dragon_attack".into(),
                actor_id: "world_sim".into(),
                location_id: "whiterun".into(),
                game_time: 10.0,
                summary: "A dragon soared over Whiterun's market square!".into(),
                significance: 0.95,
                perception_radius_meters: 50.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::Unbounded,
                reputation_delta: 0.0,
                witnesses: vec!["0x0001A677".into(), "0x00013BB9".into()],
                involved_factions: vec![],
            }))
            .await
            .unwrap();

        // 3. Feed 10 nearby NPCs (within 25m) via PerceptionSnapshot, with weapon drawn -> saw + heard + trigger.
        let mut obs_list = Vec::new();
        let base_ids = [
            ("0x0001A677", "Adrianne Avenicci", 3.0f32),
            ("0x00013BB9", "Ulfberth War-Bear", 5.0),
            ("0x0001A66A", "Amren", 7.0),
            ("0x0002C90F", "Brenuin", 9.0),
            ("0x0003707B", "Whiterun Guard 1", 11.0),
            ("0x00037070", "Whiterun Guard 2", 13.0),
            ("0x00037058", "Whiterun Guard 3", 15.0),
            ("0x001000F7", "Whiterun Guard 4", 17.0),
            ("0x03003F5E", "Lucia", 19.0),
            ("0x00013BB2", "Belethor", 22.0),
        ];
        for (id, name, dist) in base_ids {
            obs_list.push(domain::NpcLiveAwareness {
                npc_id: id.into(),
                base_form_id: None,
                voice_type: None,
                npc_name: name.into(),
                location_id: "whiterun".into(),
                is_interior: false,
                can_see_player: true,
                can_hear_player: dist <= 12.0,
                detection_level: 80,
                distance_to_player_meters: dist,
                world_pos_meters: None,
                player_is_sneaking: false,
                player_weapon_drawn: false,
                player_in_combat: false,
                npc_in_combat: false,
                npc_weapon_drawn: false,
                npc_health_pct: 1.0,
                npc_activity: None,
                seen_entities: vec![],
                heard_signals: if dist <= 12.0 {
                    vec![domain::HeardSignal {
                        source_id: Some("player".into()),
                        signal_kind: "footsteps".into(),
                        summary: "Player footsteps".into(),
                        distance_meters: dist,
                        muffled_by_wall: false,
                    }]
                } else {
                    vec![]
                },
                nearby_living_npcs: vec![],
                nearby_dead_npcs: vec![],
                nearby_items: vec![],
                updated_game_time: 10.5,
                updated_wall_ms: 0,
            });
        }
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.5,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: obs_list.clone(),
            })
            .await
            .unwrap();

        let circle = runtime.select_economy_circle();
        assert_eq!(circle.len(), 10, "Economy Circle must track all 10 nearby NPCs within 25m");

        // Now draw weapon to fire a Layer-1 sensory trigger!
        obs_list[0].player_weapon_drawn = true;
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.6,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: obs_list,
            })
            .await
            .unwrap();

        // 4. Run AI Life Loop tick -> emits rumor, worldview, ambient, and banter overlay events.
        let tick = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick.ran);
        assert_eq!(tick.economy_circle_npcs.len(), 10);

        // 5. Collect all outbound DebugOverlayEvent commands from broadcast channel.
        let mut categories = std::collections::HashSet::new();
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent { category, .. } = env.body {
                // Verify JSON serialization shape matches wire contract.
                let json = serde_json::to_value(&GameCommand::DebugOverlayEvent {
                    category: category.clone(),
                    npc_name: "Test".into(),
                    summary: "Test".into(),
                    detail: String::new(),
                    game_time_hours: 10.0,
                })
                .unwrap();
                assert_eq!(json["type"], "debug_overlay_event");
                categories.insert(category);
            }
        }
        // M15-1 (journal#308): High-signal categories route to Skyrim native HUD (WS DebugOverlayEvent),
        // while routine categories (life, saw, heard) stream 100% unfiltered to journal/SSE for Android/Dashboard.
        for expected in ["trigger", "worldview", "banter"] {
            assert!(
                categories.contains(expected),
                "Missing expected high-signal DebugOverlayEvent category '{expected}'; got: {categories:?}"
            );
        }
        let journal = runtime.journal.lock().unwrap().clone();
        for expected in ["overlay_life", "overlay_saw", "overlay_heard"] {
            assert!(
                journal.iter().any(|e| e.kind == expected),
                "Missing expected unfiltered SSE/journal category '{expected}'"
            );
        }
    }

    #[tokio::test]
    async fn m12b_1_all_npc_weapon_draw_sneak_spotted_and_guard_disambiguation() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Arm life loop on save load
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Whiterun_M12B_Test".into(),
                commit_id: String::new(),
                player_name: None,
            })
            .await
            .unwrap();

        // 2. Build 10 mixed NPCs: 7 civilians + 3 separate Whiterun Guard instances
        let npcs = [
            ("0x0001A66A", "Amren", 3.5),
            ("0x0001A677", "Adrianne Avenicci", 4.5),
            ("0x00013BB9", "Ulfberth War-Bear", 5.5),
            ("0x0002C90F", "Brenuin", 6.5),
            ("0x03003F5E", "Lucia", 7.5),
            ("0x0001A696", "Belethor", 8.5),
            ("0x00013BBE", "Ysolda", 9.5),
            ("0x001000F7", "Whiterun Guard", 10.5),
            ("0x0003707B", "Whiterun Guard", 11.5),
            ("0x00037058", "Whiterun Guard", 12.5),
        ];

        let make_batch = |weapon: bool, sneaking: bool, det: i32, can_see: bool, t: f64| {
            npcs.iter()
                .map(|(id, name, dist)| domain::NpcLiveAwareness {
                    npc_id: (*id).into(),
                    base_form_id: None,
                    voice_type: None,
                    npc_name: (*name).into(),
                    location_id: "whiterun".into(),
                    is_interior: false,
                    can_see_player: can_see,
                    can_hear_player: false,
                    detection_level: det,
                    distance_to_player_meters: *dist,
                world_pos_meters: None,
                    player_is_sneaking: sneaking,
                    player_weapon_drawn: weapon,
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
                    updated_game_time: t,
                    updated_wall_ms: 0,
                })
                .collect::<Vec<_>>()
        };

        // Baseline calm snapshot
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.0,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: make_batch(false, false, 60, true, 10.0),
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        // 3. Draw weapon -> ALL 10 NPCs (civilians + 3 disambiguated guards) emit [SAW] + [TRIGGER]
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.05,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: make_batch(true, false, 65, true, 10.05),
            })
            .await
            .unwrap();

        let mut weapon_trigger_names = std::collections::HashSet::new();
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category,
                npc_name,
                detail,
                ..
            } = env.body
            {
                if category == "trigger" && detail == "WeaponDrawnInSafeZone" {
                    weapon_trigger_names.insert(npc_name);
                }
            }
        }
        // Routine [SAW] events stream unfiltered to journal/SSE (Android Companion App) per M15-1.
        let weapon_saw_names: std::collections::HashSet<String> = runtime
            .journal
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "overlay_saw")
            .filter_map(|e| e.payload.get("npc_name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        assert_eq!(
            weapon_saw_names.len(),
            10,
            "All 10 NPCs (civilians + guards) must emit [SAW] to unfiltered SSE/journal, got: {weapon_saw_names:?}"
        );
        assert_eq!(
            weapon_trigger_names.len(),
            10,
            "All 10 NPCs must emit WeaponDrawnInSafeZone trigger, got: {weapon_trigger_names:?}"
        );
        // Verify distinct guard labels & clean civilian names
        assert!(weapon_trigger_names.contains("Amren"));
        assert!(weapon_trigger_names.contains("Lucia"));
        assert!(weapon_trigger_names.contains("Whiterun Guard #00F7"));
        assert!(weapon_trigger_names.contains("Whiterun Guard #707B"));
        assert!(weapon_trigger_names.contains("Whiterun Guard #7058"));
        assert!(!weapon_trigger_names.contains("Whiterun Guard"));

        // 4. Sneak while hidden (detection_level = -10, can_see = false) -> 0 PlayerSneakingSpotted triggers
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.10,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: make_batch(false, true, -10, false, 10.10),
            })
            .await
            .unwrap();
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent { category, detail, .. } = env.body {
                assert!(
                    !(category == "trigger" && detail == "PlayerSneakingSpotted"),
                    "Hidden sneaking must NOT fire PlayerSneakingSpotted"
                );
            }
        }

        // 5. Sneak while detected (detection_level = 65, can_see = true) -> ALL 10 emit PlayerSneakingSpotted
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.15,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: make_batch(false, true, 65, true, 10.15),
            })
            .await
            .unwrap();

        let mut sneak_trigger_names = std::collections::HashSet::new();
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category,
                npc_name,
                detail,
                ..
            } = env.body
            {
                if category == "trigger" && detail == "PlayerSneakingSpotted" {
                    sneak_trigger_names.insert(npc_name);
                }
            }
        }
        let sneak_saw_count = runtime
            .journal
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == "overlay_saw" && e.summary.contains("sneaking"))
            .count();
        assert_eq!(sneak_saw_count, 10, "All 10 NPCs must emit [SAW] with [sneaking] to unfiltered SSE/journal");
        assert_eq!(
            sneak_trigger_names.len(),
            10,
            "All 10 NPCs must emit PlayerSneakingSpotted trigger, got: {sneak_trigger_names:?}"
        );
    }

    #[tokio::test]
    async fn m13_2_world_sim_ticker_emits_named_npc_hud_events_and_commits_kg() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Before save load (unarmed), non-forced ticker step is strictly dormant.
        let dormant = runtime.run_world_sim_ticker_step(false).await.unwrap();
        assert!(dormant.is_none(), "Ticker must stay dormant before SessionLoad");

        // 2. Arm via SessionLoad.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: String::new(),
                save_name: "Whiterun_M13_Test".into(),
                player_name: None,
            })
            .await
            .unwrap();
        // Drain initial armed overlay event
        while rx.try_recv().is_ok() {}

        // 3. Run 5 autonomous world-sim ticker steps (0 LLM calls).
        let mut hud_summaries = std::collections::HashSet::new();
        let mut world_overlay_count = 0usize;
        for _ in 0..5 {
            let out = runtime
                .run_world_sim_ticker_step(false)
                .await
                .unwrap()
                .expect("armed ticker must produce WorldSimOutput");
            assert!(!out.hud_summary.is_empty());
            hud_summaries.insert(out.hud_summary.clone());

            while let Ok(env) = rx.try_recv() {
                if let GameCommand::DebugOverlayEvent {
                    category,
                    npc_name,
                    summary,
                    ..
                } = env.body
                {
                    if category == "world" {
                        assert!(!npc_name.is_empty());
                        assert!(!summary.is_empty());
                        world_overlay_count += 1;
                    }
                }
            }
        }

        assert_eq!(
            world_overlay_count, 5,
            "Each world-sim ticker step must emit a 'world' DebugOverlayEvent"
        );
        assert!(
            hud_summaries.len() >= 2,
            "Multiple ticker steps should produce varied living-world HUD summaries"
        );

        let head = runtime.kg.head().await.unwrap().expect("KG head exists");
        let events = runtime.kg.list_world_events(&head).await.unwrap();
        assert!(
            events.len() >= 5,
            "All 5 world-sim events must be committed to KG, got {}",
            events.len()
        );
    }

    #[tokio::test]
    async fn m13b_1_assault_death_and_crime_emit_named_witness_hud_events() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // Seed live perception with two distinct NPCs so #XXXX guard disambiguation is verified.
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 12.0,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: vec![
                    domain::NpcLiveAwareness {
                        npc_id: "0x001000F7".into(),
                        base_form_id: None,
                        voice_type: None,
                        npc_name: "Whiterun Guard".into(),
                        location_id: "whiterun".into(),
                        is_interior: false,
                        can_see_player: true,
                        can_hear_player: false,
                        detection_level: 50,
                        distance_to_player_meters: 8.0,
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
                        nearby_dead_npcs: vec![],
                        nearby_items: vec![],
                        nearby_living_npcs: vec![],
                        updated_game_time: 12.0,
                        updated_wall_ms: 0,
                    },
                    domain::NpcLiveAwareness {
                        npc_id: "0x0001A66A".into(),
                        base_form_id: None,
                        voice_type: None,
                        npc_name: "Amren".into(),
                        location_id: "whiterun".into(),
                        is_interior: false,
                        can_see_player: true,
                        can_hear_player: false,
                        detection_level: 50,
                        distance_to_player_meters: 5.0,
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
                        nearby_dead_npcs: vec![],
                        nearby_items: vec![],
                        nearby_living_npcs: vec![],
                        updated_game_time: 12.0,
                        updated_wall_ms: 0,
                    },
                ],
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        // 1. Witnessed CombatHit -> [ASSAULT] naming target & witness + saved to KG
        runtime
            .process_game_event(GameEvent::CombatHit {
                attacker_id: "player".into(),
                target_id: "0x0001A66A".into(),
                location_id: "whiterun".into(),
                game_time_hours: 12.1,
                witnesses: vec!["0x001000F7".into()],
            })
            .await
            .unwrap();

        let mut saw_witnessed_assault = false;
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category, summary, ..
            } = env.body
            {
                if category == "assault" {
                    assert!(summary.contains("Amren"), "expected target name: {summary}");
                    assert!(
                        summary.contains("Whiterun Guard #00F7"),
                        "expected disambiguated witness name: {summary}"
                    );
                    assert!(summary.contains("saved to KG"), "expected KG note: {summary}");
                    saw_witnessed_assault = true;
                }
            }
        }
        assert!(saw_witnessed_assault, "must emit [ASSAULT] HUD event with witnesses");

        // 2. Unwitnessed CombatHit (zero bystanders) -> victim-only (INV-1)
        runtime
            .process_game_event(GameEvent::CombatHit {
                attacker_id: "player".into(),
                target_id: "0x0001A66A".into(),
                location_id: "whiterun".into(),
                game_time_hours: 12.2,
                witnesses: vec![],
            })
            .await
            .unwrap();

        let mut saw_victim_only_assault = false;
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category, summary, ..
            } = env.body
            {
                if category == "assault" && summary.contains("no bystanders") {
                    saw_victim_only_assault = true;
                }
            }
        }
        assert!(saw_victim_only_assault, "must emit victim-only [ASSAULT] HUD note");

        // 3. Witnessed ActorDeath -> [DEATH] naming victim & witness + INV-4 dead flag
        runtime
            .process_game_event(GameEvent::ActorDeath {
                killer_id: "player".into(),
                victim_id: "0x0001A66A".into(),
                victim_name: "Amren".into(),
                location_id: "whiterun".into(),
                game_time_hours: 12.3,
                witnesses: vec!["0x001000F7".into()],
            })
            .await
            .unwrap();

        let mut saw_witnessed_death = false;
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category, summary, ..
            } = env.body
            {
                if category == "death" {
                    assert!(summary.contains("Amren"), "expected victim name: {summary}");
                    assert!(
                        summary.contains("Whiterun Guard #00F7"),
                        "expected witness name: {summary}"
                    );
                    assert!(summary.contains("saved to KG"), "expected KG note: {summary}");
                    saw_witnessed_death = true;
                }
            }
        }
        assert!(saw_witnessed_death, "must emit [DEATH] HUD event with witnesses");

        // 4. Witnessed CrimeDetected -> [CRIME] naming witness + saved to KG
        runtime
            .process_game_event(GameEvent::CrimeDetected {
                actor_id: "player".into(),
                crime_kind: "theft".into(),
                location_id: "whiterun".into(),
                game_time_hours: 12.4,
                witnesses: vec!["0x001000F7".into()],
                reputation_delta: -25.0,
            })
            .await
            .unwrap();

        let mut saw_witnessed_crime = false;
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent {
                category, summary, ..
            } = env.body
            {
                if category == "crime" {
                    assert!(summary.contains("theft"), "expected crime kind: {summary}");
                    assert!(
                        summary.contains("Whiterun Guard #00F7"),
                        "expected witness name: {summary}"
                    );
                    assert!(summary.contains("saved to KG"), "expected KG note: {summary}");
                    saw_witnessed_crime = true;
                }
            }
        }
        assert!(saw_witnessed_crime, "must emit [CRIME] HUD event with witnesses");

        let head = runtime.kg.head().await.unwrap().expect("KG head");
        let npc = runtime
            .kg
            .get_npc(&head, &"0x0001A66A".to_string())
            .await
            .unwrap()
            .expect("Amren in KG");
        assert!(npc.is_dead, "Amren must be marked dead in KG (INV-4)");
    }

    #[tokio::test]
    async fn m14_1_five_npc_pool_rebinds_on_teleport_and_banter_uses_kg_relationships() {
        let runtime = build_runtime();

        // 1. Verify lively banter defaults: 5-NPC active spawn-zone pool, 20s banter cadence.
        let cfg = runtime.ai_life_status().config;
        assert_eq!(cfg.economy_circle_max_npcs, 5);
        assert_eq!(cfg.banter_cooldown_secs, 20);

        // 2. Arm on SessionLoad.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: String::new(),
                save_name: "Whiterun_M14_Test".into(),
                player_name: None,
            })
            .await
            .unwrap();

        let make_obs = |id: &str, name: &str, loc: &str, dist: f32, gt: f64| domain::NpcLiveAwareness {
            npc_id: id.into(),
            base_form_id: None,
            voice_type: None,
            npc_name: name.into(),
            location_id: loc.into(),
            is_interior: false,
            can_see_player: true,
            can_hear_player: dist <= 12.0,
            detection_level: 50,
            distance_to_player_meters: dist,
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
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            nearby_living_npcs: vec![],
            updated_game_time: gt,
            updated_wall_ms: 0,
        };

        // 3. Stand in Whiterun surrounded by 7 NPCs -> pool caps strictly at 5 nearest Whiterun NPCs.
        let whiterun_npcs = vec![
            make_obs("0x0001A66A", "Amren", "whiterun", 3.0, 20.0),
            make_obs("0x0001A69A", "Ysolda", "whiterun", 4.5, 20.0),
            make_obs("0x0002C90F", "Brenuin", "whiterun", 6.0, 20.0),
            make_obs("0x0001A67C", "Adrianne Avenicci", "whiterun", 8.0, 20.0),
            make_obs("0x0001A683", "Eorlund Gray-Mane", "whiterun", 10.0, 20.0),
            make_obs("0x0001A682", "Idolaf Battle-Born", "whiterun", 12.0, 20.0),
            make_obs("0x0001A67F", "Belethor", "whiterun", 15.0, 20.0),
        ];
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 20.0,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: whiterun_npcs,
            })
            .await
            .unwrap();

        let whiterun_pool = runtime.select_economy_circle();
        assert_eq!(whiterun_pool.len(), 5, "Active spawn-zone pool must cap at 5 NPCs");
        assert!(whiterun_pool.iter().all(|m| m.location_id == "whiterun"));

        // 3b. Seed a concrete Whiterun local event so M26-1 gossip/event banter gate allows grounded banter.
        runtime.bump_game_time(20.0);
        let head_before = runtime.kg.head().await.unwrap().unwrap();
        let _ = runtime
            .orchestrator
            .record_world_event(
                &head_before,
                WorldEvent {
                    id: "ev_m14_whiterun_market_dispute".into(),
                    event_kind: "market_dispute".into(),
                    actor_id: "0x00013BAA".into(),
                    location_id: "whiterun".into(),
                    game_time: 20.0,
                    summary: "A loud argument broke out over caravan tariffs in Whiterun market.".into(),
                    significance: 0.7,
                    perception_radius_meters: 40.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(1),
                    reputation_delta: 0.0,
                    witnesses: vec!["0x00013BAA".into(), "0x00013BAB".into()],
                    involved_factions: vec![],
                },
            )
            .await
            .unwrap();

        // 4. Run AI Life Loop tick -> verifies radiant banter between top 2 Whiterun NPCs + KG commit.
        let tick_wr = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick_wr.ran);
        assert_eq!(tick_wr.economy_circle_npcs.len(), 5);
        assert!(tick_wr.banter_pair.is_some(), "Whiterun pool must run radiant banter");
        assert!(tick_wr.banter_lines_count >= 2);

        // 5. Teleport to Riften -> LocationEntered evicts ALL Whiterun NPCs immediately.
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "riften".into(),
                game_time_hours: 20.5,
            })
            .await
            .unwrap();
        assert!(
            runtime.select_economy_circle().is_empty(),
            "Teleporting to Riften must evict all stale Whiterun pool slots"
        );

        // 6. Riften perception arrives -> pool dynamically rebinds exclusively to Riften NPCs.
        let riften_npcs = vec![
            make_obs("0x00019DF3", "Brynjolf", "riften", 4.0, 20.6),
            make_obs("0x00019DFD", "Brand-Shei", "riften", 6.0, 20.6),
            make_obs("0x00019E0A", "Madesi", "riften", 8.0, 20.6),
        ];
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 20.6,
                location_id: "riften".into(),
                is_interior: false,
                observations: riften_npcs,
            })
            .await
            .unwrap();

        let riften_pool = runtime.select_economy_circle();
        assert_eq!(riften_pool.len(), 3);
        assert!(
            riften_pool.iter().all(|m| m.location_id == "riften"),
            "No Whiterun NPCs may remain in the active pool after teleporting to Riften"
        );

        // 7. In-game menu banter interval update works (SetBanterInterval -> ShowNotification + ShowAiCostMenu).
        let set_cmds = runtime
            .process_game_event(GameEvent::SetBanterInterval { seconds: 120 })
            .await
            .unwrap();
        assert!(matches!(set_cmds[0], GameCommand::ShowNotification { ref text } if text.contains("120s")));
        let menu_cmds = runtime
            .process_game_event(GameEvent::RequestAiCostMenu)
            .await
            .unwrap();
        assert!(matches!(
            menu_cmds[0],
            GameCommand::ShowAiCostMenu { banter_cooldown_secs: 120, .. }
        ));
    }

    #[tokio::test]
    async fn m15_1_real_time_rumor_clock_and_high_signal_hud() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Arm AI Life Loop via SessionLoad at real calendar time 31.0h.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Whiterun_M15_Test".into(),
                commit_id: String::new(),
                player_name: None,
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "whiterun".into(),
                game_time_hours: 31.0,
            })
            .await
            .unwrap();
        let head0 = runtime.ensure_head(31.0).await.unwrap();

        // 2. Inject a Rorikstead event at t=31.0h (whiterun <-> rorikstead is 14 in-game hours).
        let rorik_ev = domain::WorldEvent {
            id: "ev_rorikstead_raid_m15".into(),
            event_kind: "monster_raid".into(),
            location_id: "rorikstead".into(),
            summary: "Trolls raided Rorikstead farms".into(),
            game_time: 31.0,
            propagation_radius: domain::PropagationRadius::MaxHops(2),
            perception_radius_meters: 30.0,
            perception_channel: domain::PerceptionChannel::Sight,
            witnesses: vec!["0x00019DF3".into()],
            actor_id: "world_sim".into(),
            significance: 0.9,
            reputation_delta: 0.0,
            involved_factions: vec![],
        };
        runtime
            .orchestrator
            .record_world_event(&head0, rorik_ev)
            .await
            .unwrap();

        // 3. Run 5 consecutive AI Life ticks -> current_game_time MUST remain 31.0h and
        //    ZERO rumor grants may reach whiterun prematurely (origin rorikstead may know at t=0)!
        for _ in 0..5 {
            let tick = runtime.run_ai_life_tick(false).await.unwrap();
            assert!(tick.ran);
            assert!(
                (runtime.current_game_time() - 31.0).abs() < 1e-6,
                "run_ai_life_tick must NEVER artificially fast-forward current_game_time"
            );
            let cur_head = runtime.kg.head().await.unwrap().unwrap();
            let full = runtime.kg.query_full(&cur_head).await.unwrap();
            let whiterun_knows = full.grants.iter().any(|g| {
                g.node_id == "ev_rorikstead_raid_m15"
                    && g.scope == domain::AclScope::Location("whiterun".into())
            });
            assert!(
                !whiterun_knows,
                "14h Rorikstead rumor must NOT reach Whiterun at t=31.0h"
            );
        }

        // 4. Advance real Skyrim calendar time by +15 in-game hours (31.0h -> 46.0h) via
        //    an actual game event, then tick -> NOW the 14h rumor arrives in Whiterun!
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "whiterun".into(),
                game_time_hours: 46.0,
            })
            .await
            .unwrap();
        let tick_after = runtime.run_ai_life_tick(false).await.unwrap();
        assert!(tick_after.ran);
        let after_head = runtime.kg.head().await.unwrap().unwrap();
        let full_after = runtime.kg.query_full(&after_head).await.unwrap();
        let whiterun_knows_after = full_after.grants.iter().any(|g| {
            g.node_id == "ev_rorikstead_raid_m15"
                && g.scope == domain::AclScope::Location("whiterun".into())
        });
        assert!(
            whiterun_knows_after,
            "After 15 real in-game hours (46.0h >= 31.0h + 14.0h), Rorikstead rumor must reach Whiterun"
        );

        // Drain earlier commands before testing HUD signal filtering.
        while rx.try_recv().is_ok() {}

        // 5. High-Signal HUD filtering + unfiltered SSE/Journal stream check:
        //    routine saw/heard -> NOT pushed to Skyrim WS, STILL recorded in journal/SSE;
        //    high-signal death/world/consequence/memory/relationship -> pushed to Skyrim WS + journal/SSE!
        assert!(!SidecarRuntime::is_high_signal_hud_category("saw"));
        assert!(!SidecarRuntime::is_high_signal_hud_category("heard"));
        assert!(SidecarRuntime::is_high_signal_hud_category("death"));
        assert!(SidecarRuntime::is_high_signal_hud_category("world"));
        assert!(SidecarRuntime::is_high_signal_hud_category("consequence"));
        assert!(SidecarRuntime::is_high_signal_hud_category("memory"));
        assert!(SidecarRuntime::is_high_signal_hud_category("relationship"));

        runtime
            .push_overlay_event("saw", "Amren", "saw Player (3.0m)", "det=50", 46.0)
            .await;
        runtime
            .push_overlay_event("heard", "Amren", "heard player nearby", "", 46.0)
            .await;
        runtime
            .push_overlay_event("death", "Whiterun", "Bandit slain", "witnesses=1", 46.0)
            .await;
        runtime
            .push_overlay_event("memory", "Ralof", "Ralof will remember that you insulted him.", "kg", 46.0)
            .await;
        runtime
            .push_overlay_event("relationship", "Ralof", "Ralof's opinion of you worsened (-6)", "delta=-6.0", 46.0)
            .await;

        let mut ws_cats = Vec::new();
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::DebugOverlayEvent { category, .. } = env.body {
                ws_cats.push(category);
            }
        }
        assert_eq!(
            ws_cats,
            vec!["death", "memory", "relationship"],
            "Only high-signal categories may be routed to Skyrim native HUD"
        );

        let journal_entries = runtime.journal.lock().unwrap().clone();
        assert!(
            journal_entries.iter().any(|e| e.kind == "overlay_saw"),
            "Routine saw event MUST still stream to unfiltered journal/SSE for Android app"
        );
        assert!(
            journal_entries.iter().any(|e| e.kind == "overlay_heard"),
            "Routine heard event MUST still stream to unfiltered journal/SSE for Android app"
        );
        assert!(
            journal_entries.iter().any(|e| e.kind == "overlay_memory"),
            "Telltale memory notice MUST appear in journal/SSE"
        );
        assert!(
            journal_entries.iter().any(|e| e.kind == "overlay_relationship"),
            "Relationship shift notice MUST appear in journal/SSE"
        );
    }

    #[tokio::test]
    async fn m15_2_world_consequence_courier_and_custom_item() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Whiterun_M15_2_Test".into(),
                commit_id: String::new(),
                player_name: None,
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        let plan = runtime
            .trigger_world_consequence(Some("legendary_blade_forged"), Some("player"))
            .await
            .unwrap();
        assert_eq!(plan.template_id, "legendary_blade_forged");
        assert!(plan
            .game_directives
            .iter()
            .any(|d| matches!(d, consequence_engine::GameDirective::DeliverContract { .. })));
        assert!(plan
            .game_directives
            .iter()
            .any(|d| matches!(d, consequence_engine::GameDirective::SpawnCustomArtifact { .. })));

        let mut saw_courier = false;
        let mut saw_custom_item = false;
        let mut saw_consequence_hud = false;
        while let Ok(env) = rx.try_recv() {
            match env.body {
                GameCommand::SpawnCourierNote { title, .. } => {
                    assert!(!title.trim().is_empty(), "courier title must be non-empty");
                    saw_courier = true;
                }
                GameCommand::SpawnCustomItem {
                    base_form_id,
                    custom_name,
                    temper_health_mult,
                    target_actor_id,
                    ..
                } => {
                    assert!(base_form_id.starts_with("0x"), "base_form_id must be hex FormID: {base_form_id}");
                    assert!(!custom_name.trim().is_empty(), "custom_name must be non-empty");
                    assert!(temper_health_mult > 1.0);
                    assert_eq!(target_actor_id.as_deref(), Some("player"));
                    saw_custom_item = true;
                }
                GameCommand::DebugOverlayEvent { category, .. } if category == "consequence" => {
                    saw_consequence_hud = true;
                }
                _ => {}
            }
        }
        assert!(saw_courier, "must dispatch SpawnCourierNote");
        assert!(saw_custom_item, "must dispatch SpawnCustomItem");
        assert!(saw_consequence_hud, "must emit high-signal [CONSEQUENCE] HUD event");
        assert_eq!(runtime.recent_consequences().len(), 1);
    }

    #[tokio::test]
    async fn m16_2_skyrim_adapters_and_auto_world_sim_director() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // Configure auto-director with low significance threshold + 60s cooldown so first world-sim
        // tick triggers automatically and immediate second tick is rate-limited.
        runtime.update_director_policy(consequence_engine::ConsequencePolicy {
            enabled: true,
            use_llm: true, // MockLlmAdapter returns non-JSON -> tests graceful fallback to Skyrim catalog
            min_significance: 0.1,
            cooldown_secs: 60,
            per_arc_cooldown_secs: 0,
            max_per_session: 10,
            experimental_quest_sequels: true,
        });
        assert_eq!(runtime.director_status().total_generated, 0);

        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Whiterun_M16_2_Test".into(),
                commit_id: String::new(),
                player_name: None,
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        // 1. First live world-sim tick automatically triggers ConsequenceDirector.
        let tick1 = runtime.run_world_sim_ticker_step(false).await.unwrap();
        assert!(tick1.is_some());
        assert_eq!(
            runtime.director_status().total_generated,
            1,
            "first high-significance world-sim tick must auto-trigger ConsequenceDirector"
        );

        let mut saw_courier = false;
        let mut saw_custom_item = false;
        let mut saw_consequence_hud = false;
        while let Ok(env) = rx.try_recv() {
            match env.body {
                GameCommand::SpawnCourierNote { .. } => saw_courier = true,
                GameCommand::SpawnCustomItem { .. } => saw_custom_item = true,
                GameCommand::DebugOverlayEvent { category, .. } if category == "consequence" => {
                    saw_consequence_hud = true;
                }
                _ => {}
            }
        }
        assert!(saw_courier, "auto-director must dispatch SpawnCourierNote via SkyrimGameStreamAdapter");
        // M24-1 (#448): Auto world-event consequences must NOT inject unsolicited swords into player inventory.
        assert!(!saw_custom_item, "auto-director must NOT unconditionally dispatch SpawnCustomItem into player inventory");
        assert!(saw_consequence_hud, "auto-director must emit [CONSEQUENCE] HUD event");

        // 2. Immediate second world-sim tick MUST be rate-limited by cooldown (zero spam).
        let tick2 = runtime.run_world_sim_ticker_step(false).await.unwrap();
        assert!(tick2.is_some());
        assert_eq!(
            runtime.director_status().total_generated,
            1,
            "second rapid world-sim tick must be skipped by ConsequencePolicy cooldown"
        );
        assert!(runtime.director_status().seconds_until_next_eligible > 0);
        // Allow async EnvHttpDebugCallback tasks to flush when MULTITOOL_CALLBACK_URL is set.
        if std::env::var("MULTITOOL_CALLBACK_URL").is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    #[tokio::test]
    async fn m24_1_playtest_bugfixes_quest_stage_rep_filter_and_ws_disconnect_pause() {
        let runtime = build_runtime();

        // 1. Arm on SessionLoad.
        let _ = runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "M24_1_Test".into(),
                commit_id: String::new(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        assert!(runtime.ai_life_status().armed);

        // 2. Unnamed internal quest & stage-0 & WICourier (0x00039F82) must be ignored
        // and emit `reputation:quest_stage_ignored`.
        let head_before = runtime.ensure_head(10.0).await.unwrap();
        let _ = runtime
            .process_game_event(GameEvent::QuestStageChanged {
                quest_id: "0x000C7919".into(),
                stage: 0,
                location_id: "whiterun".into(),
                game_time_hours: 10.1,
                summary: "Quest 0x000C7919 advanced to stage 0".into(),
                witnesses: vec![],
                quest_name: None,
                quest_type: Some("Quest".into()),
                is_completed: false,
            })
            .await
            .unwrap();
        let _ = runtime
            .process_game_event(GameEvent::QuestStageChanged {
                quest_id: "0x00039F82".into(),
                stage: 200,
                location_id: "whiterun".into(),
                game_time_hours: 10.2,
                summary: "Quest 'Courier' (0x00039F82) advanced to stage 200".into(),
                witnesses: vec![],
                quest_name: Some("Courier".into()),
                quest_type: Some("Quest".into()),
                is_completed: false,
            })
            .await
            .unwrap();
        assert_eq!(
            runtime.ensure_head(10.2).await.unwrap(),
            head_before,
            "hidden/stage-0/WICourier quests must not commit to KG"
        );

        // 3. Radiant abort (stage 200, is_completed: false) must award 0.0 reputation (never wipe outlaw rep).
        let _ = runtime
            .process_game_event(GameEvent::CrimeDetected {
                actor_id: "player".into(),
                crime_kind: "assault".into(),
                location_id: "whiterun".into(),
                game_time_hours: 10.3,
                witnesses: vec!["npc_alvor".into()],
                reputation_delta: -60.0,
            })
            .await
            .unwrap();
        let _ = runtime
            .process_game_event(GameEvent::QuestStageChanged {
                quest_id: "0x000CA439".into(),
                stage: 200,
                location_id: "whiterun".into(),
                game_time_hours: 10.4,
                summary: "Quest 'Rare Gifts' (0x000CA439) advanced to stage 200".into(),
                witnesses: vec![],
                quest_name: Some("Rare Gifts".into()),
                quest_type: Some("Miscellaneous".into()),
                is_completed: false,
            })
            .await
            .unwrap();
        let head_after = runtime.ensure_head(10.4).await.unwrap();
        let events = runtime.kg.list_world_events(&head_after).await.unwrap();
        let radiant_ev = events
            .iter()
            .find(|e| e.id == "ev_quest_0x000CA439_200")
            .expect("radiant stage 200 event recorded");
        assert_eq!(
            radiant_ev.reputation_delta, 0.0,
            "radiant quest stage 200 (is_completed=false) must NOT award heroic reputation"
        );

        // 4. Diverse weapon registry has >= 10 distinct item archetypes (#450).
        let reg = crate::scenario_router::SkyrimArchetypeRegistry::new();
        let item_count = reg.list().iter().filter(|e| e.kind == "item").count();
        assert!(item_count >= 12, "expected diverse weapon/item pool, got {item_count}");

        // 5. Dropping the last WsClientGuard disarms life_loop & emits `sidecar:sim_paused_on_disconnect`.
        runtime.connected_clients.fetch_add(1, Ordering::SeqCst);
        {
            let _guard = WsClientGuard {
                runtime: runtime.clone(),
            };
            assert_eq!(runtime.connected_ws_clients(), 1);
        }
        assert_eq!(runtime.connected_ws_clients(), 0);
        assert!(
            !runtime.ai_life_status().armed,
            "disconnecting last WS client must disarm world_sim & life_loop"
        );
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }

    #[tokio::test]
    async fn m17_2_scenario_router_deferred_materialization_and_skirmish() {
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Player starts in Whiterun.
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "whiterun".into(),
                game_time_hours: 34.0,
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        // 2. Submit composite scenario targeting Riverwood (different settlement!):
        //    - Courier letter dispatches IMMEDIATELY
        //    - Orcs vs Frost Trolls skirmish + custom Skyforge sword QUEUE for Riverwood
        let req = consequence_engine::ScenarioDirectiveRequest {
            scenario_id: Some("scen_m17_riverwood_clash".into()),
            location_id: "riverwood".into(),
            location_name: Some("Riverwood".into()),
            summary: "Orc hunters clashed with Frost Trolls outside Riverwood!".into(),
            knowledge_writes: vec![],
            directives: vec![
                consequence_engine::GameDirective::DeliverContract {
                    quest_id: "q_m17_riverwood".into(),
                    sender: "Gerdur".into(),
                    title: "Urgent: Trolls at Riverwood".into(),
                    body: "Frost trolls attacked orc hunters near our bridge! Please help!".into(),
                    target_location_id: "riverwood".into(),
                    reward_currency: 500,

                    arc_id: None,

                    part_number: 1,
                },
                consequence_engine::GameDirective::SpawnSkirmish {
                    encounter_id: "enc_m17_orcs_trolls".into(),
                    location_id: "riverwood".into(),
                    side_a_archetype_id: "orc_warrior".into(),
                    side_a_count: 2,
                    side_a_label: Some("Orc Hunter".into()),
                    side_b_archetype_id: "frost_troll".into(),
                    side_b_count: 2,
                    side_b_label: Some("Raging Frost Troll".into()),
                    summary: "Orc Hunters vs Frost Trolls".into(),
                },
                consequence_engine::GameDirective::SpawnCustomArtifact {
                    item_id: "item_m17_blade".into(),
                    base_archetype_id: "skyforge_sword".into(),
                    custom_name: "Trollbane Edge".into(),
                    lore_description: "Dropped during the Riverwood skirmish.".into(),
                    power_multiplier: 1.7,
                    value_bonus: 400,
                    target_actor_id: None,
                    target_location_id: "riverwood".into(),
                },
            ],
        };

        let (plan, dispatched) = runtime.execute_director_scenario(req).await.unwrap();
        assert_eq!(plan.consequence_id, "scen_m17_riverwood_clash");
        assert_eq!(dispatched, 3);

        // Verify Courier dispatched immediately while Skirmish & CustomItem queued for Riverwood!
        let mut immediate_courier = false;
        let mut immediate_skirmish = false;
        while let Ok(env) = rx.try_recv() {
            match env.body {
                GameCommand::SpawnCourierNote { .. } => immediate_courier = true,
                GameCommand::SpawnSkirmish { .. } => immediate_skirmish = true,
                _ => {}
            }
        }
        assert!(immediate_courier, "Courier letter must dispatch immediately even from Whiterun");
        assert!(!immediate_skirmish, "Riverwood skirmish must NOT spawn while player is in Whiterun");
        assert_eq!(
            runtime.pending_scenarios.snapshot().get("riverwood").map(|v| v.len()),
            Some(2),
            "Skirmish + CustomArtifact must be queued in PendingScenarioQueue['riverwood']"
        );

        // 3. Player arrives in Riverwood -> deferred scenarios materialize automatically!
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "riverwood".into(),
                game_time_hours: 35.0,
            })
            .await
            .unwrap();

        assert!(
            runtime.pending_scenarios.snapshot().is_empty(),
            "PendingScenarioQueue['riverwood'] must be drained after arrival"
        );

        let mut saw_skirmish = false;
        let mut saw_custom_item = false;
        let mut saw_scenario_hud = false;
        while let Ok(env) = rx.try_recv() {
            match env.body {
                GameCommand::SpawnSkirmish {
                    side_a_base_form_id,
                    side_b_base_form_id,
                    side_a_count,
                    side_b_count,
                    ..
                } => {
                    assert_eq!(side_a_base_form_id, "0x00039D2E");
                    assert_eq!(side_b_base_form_id, "0x00023ABB");
                    assert_eq!(side_a_count, 2);
                    assert_eq!(side_b_count, 2);
                    saw_skirmish = true;
                }
                GameCommand::SpawnCustomItem {
                    base_form_id,
                    custom_name,
                    ..
                } => {
                    assert!(base_form_id.starts_with("0x"), "base_form_id must be hex FormID: {base_form_id}");
                    assert_eq!(custom_name, "Trollbane Edge");
                    saw_custom_item = true;
                }
                GameCommand::DebugOverlayEvent { category, .. } if category == "scenario" => {
                    saw_scenario_hud = true;
                }
                _ => {}
            }
        }
        assert!(saw_skirmish, "SpawnSkirmish must materialize on LocationEntered('riverwood')");
        assert!(saw_custom_item, "SpawnCustomItem must materialize on LocationEntered('riverwood')");
        assert!(saw_scenario_hud, "[SCENARIO] HUD notice must emit on materialization");

        if std::env::var("MULTITOOL_CALLBACK_URL").is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    #[tokio::test]
    async fn m17b_1_session_load_propagates_player_name_to_courier_letters() {
        // 1. Verify backwards-compatible JSON deserialization (with and without player_name)
        let without_name: GameEvent = serde_json::from_str(
            r#"{"type":"session_load","payload":{"commit_id":"","save_name":"OldSave"}}"#,
        )
        .unwrap();
        assert!(matches!(
            without_name,
            GameEvent::SessionLoad { player_name: None, .. }
        ));

        let with_name: GameEvent = serde_json::from_str(
            r#"{"type":"session_load","payload":{"commit_id":"","save_name":"Save12","player_name":"James"}}"#,
        )
        .unwrap();
        assert!(matches!(
            with_name,
            GameEvent::SessionLoad {
                player_name: Some(ref n),
                ..
            } if n == "James"
        ));

        // 2. Verify SessionLoad updates active_player_name and deterministic director courier letter
        //    addresses "James" directly (never "Dragonborn").
        let runtime = build_runtime();
        let mut rx = runtime.outbound_cmd_tx.subscribe();

        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: String::new(),
                save_name: "Whiterun_M17B_Test".into(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        while rx.try_recv().is_ok() {}

        let sig = consequence_engine::InboundWorldSignal {
            signal_id: "sig_m17b_player_name".into(),
            game_id: "skyrim".into(),
            event_kind: "legendary_forging".into(),
            category: "craft".into(),
            location_id: "whiterun".into(),
            location_name: "Whiterun".into(),
            summary: "Eorlund Gray-Mane forged a legendary blade in Whiterun.".into(),
            primary_actor_id: Some("0x0001A683".into()),
            primary_actor_name: Some("Eorlund Gray-Mane".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.9,
            game_time_hours: 32.0,
            metadata: Default::default(),
        };
        let mut pol = runtime.consequence_director.policy();
        pol.use_llm = false;
        runtime.consequence_director.update_policy(pol);

        let outcome = runtime
            .consequence_director
            .evaluate_signal(&sig, None, None, true)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            consequence_engine::EvaluationOutcome::Triggered { .. }
        ));

        let mut saw_personalized_courier = false;
        while let Ok(env) = rx.try_recv() {
            if let GameCommand::SpawnCourierNote { body, .. } = env.body {
                assert!(
                    !body.contains("James"),
                    "M35-2 (journal#650): Courier note body must be an impersonal public bulletin without player name 'James': {body}"
                );
                assert!(
                    !body.contains("Dragonborn"),
                    "Courier note body must NOT hardcode 'Dragonborn': {body}"
                );
                saw_personalized_courier = true;
            }
        }
        assert!(
            saw_personalized_courier,
            "Expected SpawnCourierNote addressed to 'James'"
        );
    }

    #[tokio::test]
    async fn m18_2_ephemeral_to_long_term_consolidation_promotes_on_third_incident() {
        #[derive(Default)]
        struct CaptureCb(Mutex<Vec<(String, serde_json::Value)>>);
        #[async_trait::async_trait]
        impl DebugCallbackPort for CaptureCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push((label.to_string(), payload));
            }
        }

        let wp = Arc::new(load_world_pack());
        let cap_cb = Arc::new(CaptureCb::default());
        let cb: Arc<dyn DebugCallbackPort> = cap_cb.clone();
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let root_commit = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let runtime = Arc::new(SidecarRuntime::new(wp, kg.clone(), orch, cb));

        let mk_obs = |drawn: bool, t: f64| domain::NpcLiveAwareness {
            npc_id: "whiterun_guard".into(),
            base_form_id: None,
            voice_type: None,
            npc_name: "Whiterun Guard".into(),
            location_id: "whiterun".into(),
            is_interior: false,
            distance_to_player_meters: 4.0,
                world_pos_meters: None,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 85,
            player_weapon_drawn: drawn,
            player_is_sneaking: false,
            player_in_combat: false,
            npc_in_combat: false,
            npc_weapon_drawn: false,
            npc_health_pct: 1.0,
            npc_activity: None,
            seen_entities: vec![],
            heard_signals: vec![],
            nearby_dead_npcs: vec![],
            nearby_items: vec![],
            nearby_living_npcs: vec![],
            updated_game_time: t,
            updated_wall_ms: 0,
        };

        // Incident 1 (t=10.0): single weapon draw stays strictly ephemeral (0 KG commits).
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.0,
                location_id: "whiterun".into(),
                is_interior: false,
                observations: vec![mk_obs(true, 10.0)],
            })
            .await
            .unwrap();
        assert_eq!(kg.head().await.unwrap(), Some(root_commit.clone()));
        assert!(
            !cap_cb
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(l, _)| l == "memory:consolidated")
        );

        // Holster at t=10.5, Incident 2 at t=11.0, Holster at t=11.5, Incident 3 at t=12.0.
        for (drawn, t) in [(false, 10.5), (true, 11.0), (false, 11.5), (true, 12.0)] {
            runtime
                .process_game_event(GameEvent::PerceptionSnapshot {
                    game_time_hours: t,
                    location_id: "whiterun".into(),
                    is_interior: false,
                    observations: vec![mk_obs(drawn, t)],
                })
                .await
                .unwrap();
        }

        // After 3rd incident within 12h window, pattern promotes into persistent Save-DAG KG!
        let new_commit = kg.head().await.unwrap().expect("consolidated commit");
        assert_ne!(new_commit, root_commit);
        let emitted = cap_cb.0.lock().unwrap().clone();
        assert!(
            emitted.iter().any(|(l, p)| {
                l == "memory:consolidated"
                    && p["location_id"] == "whiterun"
                    && p["count"] == 3
                    && p["pattern_kind"] == "WeaponDrawnInSafeZone"
            }),
            "Expected memory:consolidated callback after 3rd incident"
        );
        let full = kg.query_full(&new_commit).await.unwrap();
        assert!(
            full.nodes
                .iter()
                .any(|n| n.id.starts_with("ev_consol_weapon_brandishing_whiterun")),
            "Expected persistent behavioral_pattern node in SQLite KG"
        );
    }

    #[tokio::test]
    async fn m19_3_declarative_quest_lifecycle_callbacks_and_failure_branch() {
        use consequence_engine::{
            GameDirective, QuestActivationTrigger, QuestBlueprint, QuestFailureRule,
            QuestObjectiveRule, QuestOutcomeSpec, QuestStageSpec,
        };
        use domain::QuestLifecycleStatus;

        struct M19CapCb {
            events: Mutex<Vec<(String, serde_json::Value)>>,
            http: EnvHttpDebugCallback,
        }
        #[async_trait::async_trait]
        impl DebugCallbackPort for M19CapCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.events.lock().unwrap().push((label.to_string(), payload.clone()));
                self.http.emit(label, payload).await;
            }
        }

        let wp = Arc::new(load_world_pack());
        let cap_cb = Arc::new(M19CapCb {
            events: Mutex::new(Vec::new()),
            http: EnvHttpDebugCallback::from_env(),
        });
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cap_cb.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cap_cb.clone()),
        );
        let runtime = SidecarRuntime::new(wp, kg, orch, cap_cb.clone());
        // Disable background auto-director during deterministic lifecycle unit test.
        let mut pol = runtime.consequence_director.policy();
        pol.enabled = false;
        runtime.update_director_policy(pol);

        // 1. Author Dormant OnReadLetter quest
        let bp = QuestBlueprint {
            quest_id: "q_m19_coven".into(),
            title: "Ashes of the Dark Coven".into(),
            summary: "Investigate necromancers near Riverwood.".into(),
            issuer_npc_id: Some("0x00013478".into()),
            issuer_name: "Proventus Avenicci".into(),
            location_id: "riverwood".into(),
            activation: QuestActivationTrigger::OnReadLetter {
                letter_id: "letter_m19_coven".into(),
            },
            opening_directives: vec![GameDirective::DeliverContract {
                quest_id: "letter_m19_coven".into(),
                sender: "Proventus Avenicci".into(),
                title: "Sealed Order: Riverwood Coven".into(),
                body: "Open this letter to begin.".into(),
                target_location_id: "riverwood".into(),
                reward_currency: 450,

                arc_id: None,

                part_number: 1,
            }],
            stages: vec![
                QuestStageSpec {
                    stage_id: "s1_visit".into(),
                    summary: "Travel to Riverwood".into(),
                    objective: QuestObjectiveRule::VisitLocation {
                        location_id: "riverwood".into(),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: false,
                },
                QuestStageSpec {
                    stage_id: "s2_slay".into(),
                    summary: "Defeat the Coven Adept".into(),
                    objective: QuestObjectiveRule::KillTarget {
                        target_tag: "Coven Adept".into(),
                        target_name: "Coven Adept".into(),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: true,
                },
            ],
            failure_rules: vec![],
            on_success: QuestOutcomeSpec {
                reward_currency: 450,
                reward_item_tag: None,
                reputation_delta: 20.0,
                aftermath_summary: "The Riverwood coven has been defeated.".into(),
                reward_directives: vec![],
            },
            on_failure: QuestOutcomeSpec {
                reward_currency: 0,
                reward_item_tag: None,
                reputation_delta: -10.0,
                aftermath_summary: "The coven escaped.".into(),
                reward_directives: vec![],
            },
            source_quest_id: Some("MQ103".into()),
        };

        runtime.author_quest(bp).await.unwrap();
        assert_eq!(
            runtime.list_lifecycle_quests()[0].status,
            QuestLifecycleStatus::Dormant
        );

        // Bind spawned courier note FormID via CommandAck
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: "req_c1".into(),
                command: "spawn_courier_note".into(),
                success: true,
                detail: "Spawned note".into(),
                data: serde_json::json!({
                    "quest_id": "letter_m19_coven",
                    "note_form_id": "0xFF00ABCD"
                }),
            })
            .await
            .unwrap();

        // Opening the letter activates Stage 1!
        runtime
            .process_game_event(GameEvent::BookOpened {
                form_id: "0xFF00ABCD".into(),
                title: "Sealed Order: Riverwood Coven".into(),
                is_custom_courier_note: true,
                game_time_hours: 12.0,
            })
            .await
            .unwrap();
        assert_eq!(
            runtime.list_lifecycle_quests()[0].status,
            QuestLifecycleStatus::Active { stage_index: 0 }
        );

        // Visiting Riverwood advances to Stage 2!
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "riverwood".into(),
                game_time_hours: 14.0,
            })
            .await
            .unwrap();
        assert_eq!(
            runtime.list_lifecycle_quests()[0].status,
            QuestLifecycleStatus::Active { stage_index: 1 }
        );

        // Slaying Coven Adept completes the quest!
        runtime
            .process_game_event(GameEvent::ActorDeath {
                killer_id: "player".into(),
                victim_id: "0xFF009999".into(),
                victim_name: "Coven Adept".into(),
                location_id: "riverwood".into(),
                game_time_hours: 15.0,
                witnesses: vec![],
            })
            .await
            .unwrap();
        assert_eq!(
            runtime.list_lifecycle_quests()[0].status,
            QuestLifecycleStatus::Completed
        );

        // 2. Failure branch: Immediate quest with TimeExpired
        let bp_fail = QuestBlueprint {
            quest_id: "q_m19_timed".into(),
            title: "Urgent Delivery".into(),
            summary: "Deliver before dawn.".into(),
            issuer_npc_id: None,
            issuer_name: "Alvor".into(),
            location_id: "riverwood".into(),
            activation: QuestActivationTrigger::Immediate,
            opening_directives: vec![],
            stages: vec![QuestStageSpec {
                stage_id: "s1".into(),
                summary: "Visit Whiterun".into(),
                objective: QuestObjectiveRule::VisitLocation {
                    location_id: "whiterun".into(),
                },
                on_enter_spawns: vec![],
                branches: vec![],
                is_terminal: true,
            }],
            failure_rules: vec![QuestFailureRule::TimeExpired {
                deadline_hours: 50.0,
            }],
            on_success: QuestOutcomeSpec {
                reward_currency: 100,
                reward_item_tag: None,
                reputation_delta: 5.0,
                aftermath_summary: "Delivered on time.".into(),
                reward_directives: vec![],
            },
            on_failure: QuestOutcomeSpec {
                reward_currency: 0,
                reward_item_tag: None,
                reputation_delta: -5.0,
                aftermath_summary: "Missed the deadline.".into(),
                reward_directives: vec![],
            },
            source_quest_id: None,
        };
        runtime.author_quest(bp_fail).await.unwrap();
        runtime
            .process_game_event(GameEvent::GameTimeAdvanced {
                new_game_time_hours: 55.0,
            })
            .await
            .unwrap();
        assert!(matches!(
            runtime.list_lifecycle_quests()[1].status,
            QuestLifecycleStatus::Failed { .. }
        ));

        // Verify all 5 planned callbacks fired in exact sequence!
        let labels: Vec<String> = cap_cb
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .collect();
        for expected in [
            "quest:authored",
            "quest:activated",
            "quest:stage_advanced",
            "quest:completed",
            "quest:failed",
        ] {
            assert!(
                labels.iter().any(|l| l == expected),
                "Missing expected callback '{expected}' in {labels:?}"
            );
        }
    }

    #[tokio::test]
    async fn m20_2_universal_raw_stream_capture_and_session_rotation() {
        use adapter_kg_sqlite::SqliteSessionAuditLog;
        use domain::{
            AuditStreamKind, AuditingKgWrapper, AuditingLlmWrapper, InputMode, SceneContext,
            SessionAuditPort, SessionAuditQuery,
        };

        struct M20CapCb {
            events: Mutex<Vec<(String, serde_json::Value)>>,
            http: EnvHttpDebugCallback,
        }
        #[async_trait::async_trait]
        impl DebugCallbackPort for M20CapCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.events
                    .lock()
                    .unwrap()
                    .push((label.to_string(), payload.clone()));
                self.http.emit(label, payload).await;
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!("skyrim_m20_2_{}", Uuid::new_v4().simple()));
        let wp = Arc::new(load_world_pack());
        let cap_cb = Arc::new(M20CapCb {
            events: Mutex::new(Vec::new()),
            http: EnvHttpDebugCallback::from_env(),
        });
        let audit: Arc<dyn SessionAuditPort> = Arc::new(
            SqliteSessionAuditLog::new(&tmp_dir)
                .unwrap()
                .with_debug_callback(cap_cb.clone()),
        );
        let raw_kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cap_cb.clone()),
        );
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(AuditingKgWrapper::new(raw_kg, audit.clone()));
        let root_commit = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let llm: Arc<dyn domain::LLMPort> = Arc::new(AuditingLlmWrapper::new(
            Arc::new(MockLlmAdapter),
            audit.clone(),
        ));
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                llm,
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cap_cb.clone()),
        );
        let runtime = SidecarRuntime::new_with_audit(wp, kg, orch, cap_cb.clone(), audit.clone());

        // 1. First SessionLoad -> opens session #1 (.sqlite)
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Save12_M20_Test".into(),
                commit_id: root_commit.clone(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        let s1 = audit.active_session().await.unwrap().expect("session 1 active");

        // 2. Dialogue + PlayerUtterance -> triggers AuditingLlmWrapper (LlmRequest + LlmResponse) + KgCommit
        let scene = SceneContext {
            location_id: "whiterun".into(),
            game_time_hours: 12.0,
            weather: Some("Clear".into()),
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["0x0001A66A".into()],
            nearby_items: vec![],
        };
        runtime
            .process_game_event(GameEvent::DialogueStarted {
                npc_id: "0x0001A66A".into(),
                npc_name: "Amren".into(),
                scene: scene.clone(),
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::PlayerUtterance {
                npc_id: "0x0001A66A".into(),
                text: "How are things in Whiterun, Amren?".into(),
                mode: InputMode::Speech,
                scene,
            })
            .await
            .unwrap();

        // 3. Push outbound GameCommand + receive matching CommandAck (paired by request_id)
        runtime
            .push_game_command(GameCommand::QueryGameState {
                request_id: "req_m20_ping".into(),
                open_latest_courier_note: Some(false),
                screenshot_path: None,
            })
            .await;
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: "req_m20_ping".into(),
                command: "query_game_state".into(),
                success: true,
                detail: "Queried live state".into(),
                data: serde_json::json!({ "location_id": "whiterun" }),
            })
            .await
            .unwrap();

        // 4. Second SessionLoad of the EXACT SAME save -> seals session #1 and opens session #2
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Save12_M20_Test".into(),
                commit_id: root_commit,
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        let s2 = audit.active_session().await.unwrap().expect("session 2 active");
        assert_ne!(s1.session_id, s2.session_id);

        // Verify session #1 is permanently sealed and captured ALL stream kinds with raw JSON
        let sessions = audit.list_sessions().await.unwrap();
        let s1_info = sessions.iter().find(|s| s.session_id == s1.session_id).unwrap();
        assert!(s1_info.sealed);
        assert!(s1_info.closed_at_ms.is_some());

        let page = audit
            .read_session_records(
                &s1.session_id,
                SessionAuditQuery {
                    limit: 200,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        for kind in [
            AuditStreamKind::GameEvent,
            AuditStreamKind::GameCommand,
            AuditStreamKind::CommandAck,
            AuditStreamKind::LlmRequest,
            AuditStreamKind::LlmResponse,
            AuditStreamKind::KgCommit,
        ] {
            assert!(
                page.records.iter().any(|r| r.stream_kind == kind),
                "Missing expected AuditStreamKind::{kind:?} in session #1 records"
            );
        }

        // Verify LlmRequest <-> LlmResponse correlation_id pairing
        let llm_req = page
            .records
            .iter()
            .find(|r| r.stream_kind == AuditStreamKind::LlmRequest)
            .unwrap();
        let step = audit
            .read_session_step(&s1.session_id, llm_req.seq)
            .await
            .unwrap()
            .unwrap();
        assert!(
            step.correlated
                .iter()
                .any(|c| c.stream_kind == AuditStreamKind::LlmResponse),
            "Expected correlated LlmResponse for LlmRequest step"
        );

        // Verify GameCommand <-> CommandAck correlation_id pairing
        let cmd_rec = page
            .records
            .iter()
            .find(|r| r.correlation_id.as_deref() == Some("req_m20_ping") && r.stream_kind == AuditStreamKind::GameCommand)
            .unwrap();
        let cmd_step = audit
            .read_session_step(&s1.session_id, cmd_rec.seq)
            .await
            .unwrap()
            .unwrap();
        assert!(
            cmd_step
                .correlated
                .iter()
                .any(|c| c.stream_kind == AuditStreamKind::CommandAck),
            "Expected correlated CommandAck for GameCommand step"
        );

        // Verify planned callbacks in exact sequence
        let labels: Vec<String> = cap_cb
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .collect();
        let idx_open1 = labels.iter().position(|l| l == "audit:session_opened").unwrap();
        let idx_ev = labels[idx_open1..].iter().position(|l| l == "ws:game_event_received").unwrap() + idx_open1;
        let idx_cmd = labels[idx_ev..].iter().position(|l| l == "game:command_pushed").unwrap() + idx_ev;
        let idx_seal = labels[idx_cmd..].iter().position(|l| l == "audit:session_sealed").unwrap() + idx_cmd;
        let idx_open2 = labels[idx_seal..].iter().position(|l| l == "audit:session_opened").unwrap() + idx_seal;
        assert!(idx_open1 < idx_ev && idx_ev < idx_cmd && idx_cmd < idx_seal && idx_seal < idx_open2);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn m21_2_russian_utterance_auto_detects_and_propagates_to_director_prompt() {
        use consequence_engine::InboundWorldSignal;
        use domain::{InputMode, LLMPort, LlmRequest, LlmResponse, SceneContext};

        struct CapturingLlm {
            captured_prompts: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for CapturingLlm {
            async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
                self.captured_prompts
                    .lock()
                    .unwrap()
                    .push(request.system_directives.clone());
                if request.npc.id == "global_director" {
                    Ok(LlmResponse {
                        reply_text: serde_json::json!({
                            "aftermath_summary": "В Вайтране ходят слухи о тёмном ритуале.",
                            "local_actor_memory": "Амрен встревожен.",
                            "contract_sender": "Провентус Авениччи",
                            "contract_title": "Срочное поручение",
                            "contract_body": "Джеймс, нам нужна твоя помощь у стен Вайтрана.",
                            "reward_currency": 500,
                            "custom_item_name": "Клинок Рассвета",
                            "custom_item_lore": "Древний нордский клинок.",
                            "base_archetype_id": "0x00013991",
                            "power_multiplier": 1.65,
                            "agent_reaction_prompt": "Обсудите тревожные вести с путником."
                        })
                        .to_string(),
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    })
                } else {
                    Ok(LlmResponse {
                        reply_text: "Приветствую тебя в Вайтране, путник!".into(),
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    })
                }
            }
        }

        struct M21CapCb {
            events: Mutex<Vec<(String, serde_json::Value)>>,
            http: EnvHttpDebugCallback,
        }
        #[async_trait::async_trait]
        impl DebugCallbackPort for M21CapCb {
            async fn emit(&self, label: &str, payload: serde_json::Value) {
                self.events
                    .lock()
                    .unwrap()
                    .push((label.to_string(), payload.clone()));
                self.http.emit(label, payload).await;
            }
        }

        let wp = Arc::new(load_world_pack());
        let cap_cb = Arc::new(M21CapCb {
            events: Mutex::new(Vec::new()),
            http: EnvHttpDebugCallback::from_env(),
        });
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let root_commit = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cap_llm = Arc::new(CapturingLlm {
            captured_prompts: Mutex::new(Vec::new()),
        });
        let lang_tracker = Arc::new(domain::LanguageTracker::new(None, "en".into()));
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                cap_llm.clone(),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_language_tracker(lang_tracker)
            .with_debug_callback(cap_cb.clone()),
        );
        let runtime = SidecarRuntime::new(wp, kg, orch, cap_cb.clone());
        assert_eq!(runtime.language_tracker.effective().effective_code, "en");

        let scene = SceneContext {
            location_id: "whiterun".into(),
            game_time_hours: 12.0,
            weather: Some("Clear".into()),
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["0x0001A66A".into()],
            nearby_items: vec![],
        };
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Save12_LangTest".into(),
                commit_id: root_commit,
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::DialogueStarted {
                npc_id: "0x0001A66A".into(),
                npc_name: "Amren".into(),
                scene: scene.clone(),
            })
            .await
            .unwrap();

        // Player speaks Russian -> auto-switches effective language to "ru" and emits language:updated!
        runtime
            .process_game_event(GameEvent::PlayerUtterance {
                npc_id: "0x0001A66A".into(),
                text: "Привет, Амрен! Как дела в Вайтране?".into(),
                mode: InputMode::Speech,
                scene,
            })
            .await
            .unwrap();
        assert_eq!(runtime.language_tracker.effective().effective_code, "ru");

        // Trigger ConsequenceDirector -> must include "Russian (ru)" in its LLM system_directives!
        let mut pol = runtime.consequence_director.policy();
        pol.enabled = true;
        pol.use_llm = true;
        pol.cooldown_secs = 0;
        runtime.update_director_policy(pol);

        let sig = InboundWorldSignal {
            signal_id: "sig_m21_ru".into(),
            game_id: "skyrim".into(),
            event_kind: "dark_resurrection".into(),
            category: "arcane".into(),
            location_id: "whiterun".into(),
            location_name: "Whiterun".into(),
            summary: "Dark ritual spotted near Whiterun".into(),
            primary_actor_id: Some("0x0001A66A".into()),
            primary_actor_name: Some("Amren".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.9,
            game_time_hours: 12.5,
            metadata: std::collections::HashMap::new(),
        };
        runtime
            .consequence_director
            .evaluate_signal(&sig, None, None, true)
            .await
            .unwrap();

        let prompts = cap_llm.captured_prompts.lock().unwrap().clone();
        assert!(
            prompts.iter().any(|p| p.contains("Skyrim Global AI Consequence Director") && p.contains("Russian (ru)")),
            "Expected ConsequenceDirector prompt to contain Russian (ru) directive, got: {prompts:?}"
        );

        let events = cap_cb.events.lock().unwrap().clone();
        assert!(
            events.iter().any(|(l, p)| l == "language:updated" && p["effective_code"] == "ru"),
            "Expected language:updated callback with effective_code=ru"
        );
    }

    #[tokio::test]
    async fn m24_2_pasm_contract_repair_and_durable_npc_sessions_e2e() {
        use adapter_kg_sqlite::SqliteKnowledgeGraph;
        use adapter_mcp_world::PortableWorldMcpAdapter;
        use adapter_tts::ProfileStubTtsAdapter;
        use consequence_engine::{DirectorLlmPort, InboundWorldSignal, KnowledgeSnapshot};
        use domain::{
            AgentOrchestrator, GraphDistancePropagator, InputMode, LLMPort, LlmMemoryExtractor,
            LlmRequest, LlmResponse, MemoryExtractionInput, MemoryExtractorPort,
            NpcConversationStore, SceneContext, ToolKind,
        };
        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Mock LLM that intentionally returns malformed JSON on attempt 1 of every contract
        // (Memory Scribe, Worldview, Consequence Director) and valid JSON on attempt 2, while
        // also recording conversation_id, history_messages, and ActionDecision tools.
        struct RepairAndSessionMockLlm {
            scribe_attempts: AtomicUsize,
            worldview_attempts: AtomicUsize,
            director_attempts: AtomicUsize,
            seen_dialogue_conv_ids: Mutex<Vec<Option<String>>>,
            seen_dialogue_history_lens: Mutex<Vec<usize>>,
            action_decision_had_query_tool: Mutex<bool>,
        }

        #[async_trait::async_trait]
        impl LLMPort for RepairAndSessionMockLlm {
            async fn generate(&self, req: LlmRequest) -> domain::DomainResult<LlmResponse> {
                if req.state_augmentation.contains("memory_scribe") {
                    let n = self.scribe_attempts.fetch_add(1, Ordering::SeqCst);
                    let reply = if n == 0 {
                        "NOT VALID JSON {{{".to_string()
                    } else {
                        r#"{"personal_facts":[{"summary":"Player promised to watch the gates.","subject_id":"player","importance":0.8,"hud_memory_notice":"Amren will remember your pledge."}],"relationship_shifts":[{"delta":3.0,"reason":"Offered aid","add_trait":null}],"gossip_candidates":[]}"#.to_string()
                    };
                    return Ok(LlmResponse {
                        reply_text: reply,
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    });
                }
                if req.state_augmentation.contains("worldview_opinion") {
                    let n = self.worldview_attempts.fetch_add(1, Ordering::SeqCst);
                    let reply = if n == 0 {
                        r#"{"stance":"Bad sentiment","sentiment":"banana"}"#.to_string()
                    } else {
                        r#"{"stance":"Whiterun must stay vigilant after the raid.","sentiment":"uneasy","spoken_thought":"Trouble on the roads again...","hud_memory_notice":null}"#.to_string()
                    };
                    return Ok(LlmResponse {
                        reply_text: reply,
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    });
                }
                if req.state_augmentation.contains("consequence_director_draft") {
                    let n = self.director_attempts.fetch_add(1, Ordering::SeqCst);
                    let reply = if n == 0 {
                        "{broken".to_string()
                    } else {
                        r#"{"aftermath_summary":"Stray wolves spooked Pelagia Farm's livestock.","local_actor_memory":"Heard wolves harassed Pelagia Farm.","contract_sender":"Severio Pelagia","contract_title":"Wolves at Pelagia Farm","contract_body":"Traveler, help drive wolves away from Pelagia Farm outside Whiterun.","reward_currency":350,"custom_item_name":null,"custom_item_lore":null,"base_archetype_id":"0x00013989","power_multiplier":1.0,"agent_reaction_prompt":"Locals worry about livestock.","authored_quest":null,"skip_sequel_reason":null}"#.to_string()
                    };
                    return Ok(LlmResponse {
                        reply_text: reply,
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    });
                }

                if req.state_augmentation.contains("ACTION_DECISION") {
                    if req.available_tools.iter().any(|t| t.kind == ToolKind::Query) {
                        *self.action_decision_had_query_tool.lock().unwrap() = true;
                    }
                    return Ok(LlmResponse {
                        reply_text: "NONE".into(),
                        tool_calls: vec![],
                        relationship_delta: None,
                        new_trait: None,
                        usage: None,
                    });
                }

                self.seen_dialogue_conv_ids
                    .lock()
                    .unwrap()
                    .push(req.conversation_id.clone());
                self.seen_dialogue_history_lens
                    .lock()
                    .unwrap()
                    .push(req.history_messages.len());
                Ok(LlmResponse {
                    reply_text: format!("Well met in Whiterun (turn reply to: {}).", req.user_message),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
        }

        let mock_llm = Arc::new(RepairAndSessionMockLlm {
            scribe_attempts: AtomicUsize::new(0),
            worldview_attempts: AtomicUsize::new(0),
            director_attempts: AtomicUsize::new(0),
            seen_dialogue_conv_ids: Mutex::new(Vec::new()),
            seen_dialogue_history_lens: Mutex::new(Vec::new()),
            action_decision_had_query_tool: Mutex::new(false),
        });

        let cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(EnvHttpDebugCallback::from_env());

        // 1. Memory Scribe repair loop
        let scribe = LlmMemoryExtractor::new(mock_llm.clone()).with_debug_cb(cb.clone());
        let proposals = scribe
            .extract(&MemoryExtractionInput {
                npc_id: "0x0001A66A".into(),
                npc_name: "Amren".into(),
                speaker_text: "I promise to help watch the Whiterun gates.".into(),
                npc_reply: "Thank you, friend.".into(),
                scene: SceneContext {
                    location_id: "whiterun".into(),
                    game_time_hours: 12.0,
                    weather: Some("Clear".into()),
                    player_activity: None,
                    npc_activity: None,
                    nearby_npcs: vec![],
                    nearby_items: vec![],
                },
                game_time: 12.0,
            })
            .await
            .unwrap();
        assert_eq!(mock_llm.scribe_attempts.load(Ordering::SeqCst), 2);
        assert!(!proposals.is_empty());

        // 2. Consequence Director repair loop
        let dir_adapter = director_adapters::SkyrimLlmDirectorAdapter {
            llm: mock_llm.clone(),
            archetypes: Arc::new(scenario_router::SkyrimArchetypeRegistry::default()),
            language_tracker: Arc::new(domain::LanguageTracker::default()),
            debug_cb: cb.clone(),
        };
        let draft = dir_adapter
            .synthesize_consequence(
                &InboundWorldSignal {
                    signal_id: "sig_m24_2".into(),
                    game_id: "skyrim".into(),
                    event_kind: "wolf_raid".into(),
                    category: "wildlife".into(),
                    location_id: "whiterun".into(),
                    location_name: "Whiterun".into(),
                    summary: "Wolves approached Pelagia Farm".into(),
                    primary_actor_id: Some("0x0001A66A".into()),
                    primary_actor_name: Some("Amren".into()),
                    secondary_actor_id: None,
                    secondary_actor_name: None,
                    significance: 0.85,
                    game_time_hours: 12.0,
                    metadata: HashMap::new(),
                },
                &KnowledgeSnapshot {
                    location_id: "whiterun".into(),
                    location_name: "Whiterun".into(),
                    local_actors: vec![],
                    recent_facts: vec![],
                    player_standing: 0.0,
                    player_name: Some("Loki".into()),
                    player_quests: vec![],
                },
                "0x00013989",
            )
            .await
            .unwrap()
            .expect("repaired ConsequenceDraft expected");
        assert_eq!(mock_llm.director_attempts.load(Ordering::SeqCst), 2);
        assert!(draft.aftermath_summary.contains("Pelagia Farm"));

        // 3. Durable Per-NPC Session across sidecar restart + compaction + ActionDecision tool check
        let tmp_dir = std::env::temp_dir().join(format!(
            "skyrim_ai_m24_2_e2e_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let sessions_path = tmp_dir.join("npc_sessions.json");
        let pack = Arc::new(load_world_pack());
        let npc_id = pack
            .npcs
            .iter()
            .find(|n| !n.is_dead && n.current_location == "whiterun")
            .or_else(|| pack.npcs.iter().find(|n| !n.is_dead))
            .expect("living npc in world pack")
            .id
            .clone();
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(pack.clone()),
        );
        let root = kg.init_from_world_pack(&pack, 10.0).await.unwrap();

        let orch1 = AgentOrchestrator::new(
            pack.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            mock_llm.clone(),
            Arc::new(ProfileStubTtsAdapter),
            Arc::new(PortableWorldMcpAdapter::new(pack.supported_tools.clone())),
        )
        .with_npc_sessions(Arc::new(NpcConversationStore::open(sessions_path.clone(), 4)))
        .with_debug_callback(cb.clone());

        let scene = SceneContext {
            location_id: "whiterun".into(),
            game_time_hours: 10.5,
            weather: Some("Clear".into()),
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![npc_id.clone()],
            nearby_items: vec![],
        };
        let t1 = orch1
            .handle_player_input(&root, &npc_id, "Hello there!", InputMode::Speech, &scene)
            .await
            .unwrap();
        // Worldview repair check
        let ev_commit = orch1
            .record_world_event(
                &t1.new_commit_id,
                domain::WorldEvent {
                    id: "ev_m24_2_raid".into(),
                    event_kind: "wolf_raid".into(),
                    actor_id: "wolves".into(),
                    location_id: "whiterun".into(),
                    summary: "Wolves prowled outside Whiterun.".into(),
                    game_time: 10.6,
                    significance: 0.85,
                    witnesses: vec![npc_id.clone()],
                    involved_factions: vec![],
                    propagation_radius: domain::PropagationRadius::MaxHops(1),
                    reputation_delta: 0.0,
                    perception_channel: domain::PerceptionChannel::Sight,
                    perception_radius_meters: 30.0,
                },
            )
            .await
            .unwrap();
        let wv = orch1
            .synthesize_worldview_for_npc(
                &ev_commit,
                &npc_id,
                10.7,
                &domain::WorldviewSynthesisConfig::default(),
            )
            .await
            .unwrap();
        assert_eq!(mock_llm.worldview_attempts.load(Ordering::SeqCst), 2);
        assert_eq!(wv.opinions.len(), 1);
        assert_eq!(wv.opinions[0].sentiment, "uneasy");

        // Simulate sidecar restart: brand new AgentOrchestrator loading same sessions_path!
        let orch2 = AgentOrchestrator::new(
            pack.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            mock_llm.clone(),
            Arc::new(ProfileStubTtsAdapter),
            Arc::new(PortableWorldMcpAdapter::new(pack.supported_tools.clone())),
        )
        .with_npc_sessions(Arc::new(NpcConversationStore::open(sessions_path.clone(), 4)))
        .with_debug_callback(cb.clone());

        let t2 = orch2
            .handle_player_input(&wv.new_commit_id, &npc_id, "Any news on the wolves?", InputMode::Speech, &scene)
            .await
            .unwrap();
        let _t3 = orch2
            .handle_player_input(&t2.new_commit_id, &npc_id, "I will handle them tonight.", InputMode::Speech, &scene)
            .await
            .unwrap();

        let conv_ids = mock_llm.seen_dialogue_conv_ids.lock().unwrap().clone();
        assert_eq!(conv_ids.len(), 3);
        assert!(conv_ids[0].is_some());
        assert_eq!(conv_ids[0], conv_ids[1], "conversation_id must survive sidecar restart");
        assert_eq!(conv_ids[1], conv_ids[2], "conversation_id must survive compaction");

        let hist_lens = mock_llm.seen_dialogue_history_lens.lock().unwrap().clone();
        assert_eq!(hist_lens[0], 0);
        assert_eq!(hist_lens[1], 2, "turn 2 after restart must receive turn 1 history");
        assert!(hist_lens[2] >= 4, "turn 3 must receive turns 1-2 history");
        assert!(
            !*mock_llm.action_decision_had_query_tool.lock().unwrap(),
            "ActionDecision must never expose Query tools in OpenAI tools array"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn m24_4_witcher_dag_quest_book_opened_branch_follow_reward_and_native_slot_e2e() {
        use adapter_kg_sqlite::SqliteKnowledgeGraph;
        use adapter_mcp_world::PortableWorldMcpAdapter;
        use adapter_tts::ProfileStubTtsAdapter;
        use domain::{
            AgentOrchestrator, GameCommand, GameEvent, GraphDistancePropagator, InputMode,
            LLMPort, LlmRequest, LlmResponse, QuestDagPatternKind, QuestLifecycleStatus,
            SceneContext, instantiate_dag_pattern, run_pasm_quest_authoring,
        };

        // Verify semantic spell/shout/skill registry lookups (#462, #463)
        let reg = scenario_router::SkyrimArchetypeRegistry::new();
        assert_eq!(reg.resolve_spell("calm").0, "0x0004DEE9");
        assert_eq!(reg.resolve_spell("oakflesh").0, "0x0005AD5C");
        assert_eq!(reg.resolve_shout("kyne_peace").0, "0x0006029A");
        assert_eq!(scenario_router::SkyrimArchetypeRegistry::normalize_skill("speechcraft"), "Speech");

        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb: Arc<dyn domain::DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());

        // 1. 2-Phase PASM JIT Quest Authoring (emits `quest_dag:pattern_selected`)
        let emp_bp = instantiate_dag_pattern(
            QuestDagPatternKind::EmpatheticCrossroads,
            "q_m24_4_emp",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            12.0,
        );
        let emp_json = serde_json::to_string(&emp_bp).unwrap();
        struct TwoPhaseMockLlm {
            replies: Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LLMPort for TwoPhaseMockLlm {
            async fn generate(&self, _req: LlmRequest) -> domain::DomainResult<LlmResponse> {
                let r = self
                    .replies
                    .lock()
                    .unwrap()
                    .pop()
                    .unwrap_or_else(|| "Well met.".into());
                Ok(LlmResponse {
                    reply_text: r,
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
        }
        let llm = Arc::new(TwoPhaseMockLlm {
            replies: Mutex::new(vec![
                emp_json,
                r#"{"should_author_quest":true,"pattern":"empathetic_crossroads","theme":"human drama","rationale":"A quiet compassionate story fits Whiterun."}"#.into(),
            ]),
        });
        let (pattern, authored_bp) = run_pasm_quest_authoring(
            llm.as_ref(),
            "A local resident seems heartbroken in Whiterun.",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            12.0,
            Some(cb.as_ref()),
        )
        .await
        .unwrap()
        .expect("authored DAG quest");
        assert_eq!(pattern, QuestDagPatternKind::EmpatheticCrossroads);

        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                llm,
                Arc::new(ProfileStubTtsAdapter),
                Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone())),
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));
        let mut cmd_rx = rt.outbound_cmd_tx.subscribe();

        // 2. Register empathetic DAG quest + bind courier letter -> BookOpened emits BindNativeQuestSlot!
        rt.author_quest(authored_bp).await.unwrap();
        rt.process_game_event(GameEvent::CommandAck {
            request_id: "req_c_emp".into(),
            command: "spawn_courier_note".into(),
            success: true,
            detail: "ok".into(),
            data: serde_json::json!({
                "quest_id": "letter_q_m24_4_emp",
                "note_form_id": "0xFF00E123"
            }),
        })
        .await
        .unwrap();

        rt.process_game_event(GameEvent::BookOpened {
            form_id: "0xFF00E123".into(),
            title: "A Quiet Favor in Whiterun".into(),
            is_custom_courier_note: true,
            game_time_hours: 12.5,
        })
        .await
        .unwrap();

        // Stage 1: Talk to Ysolda -> advances to Stage 2 (branching stage!)
        let scene = SceneContext {
            location_id: "whiterun".into(),
            game_time_hours: 13.0,
            weather: Some("Clear".into()),
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        rt.process_game_event(GameEvent::DialogueStarted {
            npc_id: "Ysolda".into(),
            npc_name: "Ysolda".into(),
            scene: scene.clone(),
        })
        .await
        .unwrap();

        // Stage 2: Player chooses empathetic branch -> emits `quest_dag:stage_branched` + AdvanceNativeQuestSlot!
        rt.process_game_event(GameEvent::PlayerUtterance {
            npc_id: "0x0001A677".into(),
            text: "Let us approach this with empathy and kindness.".into(),
            mode: InputMode::Speech,
            scene: scene.clone(),
        })
        .await
        .unwrap();

        // Stage 3 (terminal branch epilogue): Talk to Ysolda -> CompleteNativeQuestSlot + GrantSpell + GrantSkillXp!
        rt.process_game_event(GameEvent::DialogueStarted {
            npc_id: "Ysolda".into(),
            npc_name: "Ysolda".into(),
            scene,
        })
        .await
        .unwrap();

        assert_eq!(
            rt.list_lifecycle_quests()[0].status,
            QuestLifecycleStatus::Completed
        );

        // 3. Also test LostLivestockHerding -> SetFollowPlayer + ActorArrivedAtLocation!
        let herd_bp = instantiate_dag_pattern(
            QuestDagPatternKind::LostLivestockHerding,
            "q_m24_4_goat",
            "whiterun",
            "Whiterun",
            "Severio Pelagia",
            "Loki",
            14.0,
        );
        rt.author_quest(herd_bp).await.unwrap();
        rt.process_game_event(GameEvent::BookOpened {
            form_id: "0xFF00G456".into(),
            title: "Lost Goat Near Whiterun".into(),
            is_custom_courier_note: true,
            game_time_hours: 14.1,
        })
        .await
        .unwrap();
        rt.process_game_event(GameEvent::LocationEntered {
            location_id: "whiterun".into(),
            game_time_hours: 14.2,
        })
        .await
        .unwrap();
        rt.process_game_event(GameEvent::ActorArrivedAtLocation {
            actor_id: "goat_q_m24_4_goat".into(),
            actor_name: "Severio Pelagia's Lost Goat".into(),
            location_id: "whiterun".into(),
            game_time_hours: 14.5,
        })
        .await
        .unwrap();

        let mut saw_bind = false;
        let mut saw_advance = false;
        let mut saw_complete = false;
        let mut saw_spell = false;
        let mut saw_skill_xp = false;
        let mut saw_follow = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                GameCommand::BindNativeQuestSlot { .. } => saw_bind = true,
                GameCommand::AdvanceNativeQuestSlot { .. } => saw_advance = true,
                GameCommand::CompleteNativeQuestSlot { .. } => saw_complete = true,
                GameCommand::GrantSpell { .. } => saw_spell = true,
                GameCommand::GrantSkillXp { .. } => saw_skill_xp = true,
                GameCommand::SetFollowPlayer { .. } => saw_follow = true,
                _ => {}
            }
        }
        assert!(saw_bind, "expected BindNativeQuestSlot command");
        assert!(saw_advance, "expected AdvanceNativeQuestSlot command");
        assert!(saw_complete, "expected CompleteNativeQuestSlot command");
        assert!(saw_spell, "expected GrantSpell reward command");
        assert!(saw_skill_xp, "expected GrantSkillXp reward command");
        assert!(saw_follow, "expected SetFollowPlayer herding command");
    }

    #[tokio::test]
    async fn m24_5_native_quest_slot_rewards_and_escort_ws_roundtrip_and_callbacks() {
        use adapter_kg_sqlite::SqliteKnowledgeGraph;
        use adapter_llm::MockLlmAdapter;
        use adapter_mcp_world::PortableWorldMcpAdapter;
        use adapter_tts::ProfileStubTtsAdapter;
        use domain::{AgentOrchestrator, Envelope, GameCommand, GameEvent, GraphDistancePropagator};

        // 1. JSON wire round-trip check for all 8 M24-5 native commands
        let cmds = vec![
            GameCommand::BindNativeQuestSlot {
                request_id: "req_bind_1".into(),
                quest_id: "q_m24_5".into(),
                slot_index: 0,
                title: "A Quiet Word in Whiterun".into(),
                summary: "Help a local resident.".into(),
                objective_text: "Speak with Ysolda".into(),
                target_location_id: "whiterun".into(),
            },
            GameCommand::AdvanceNativeQuestSlot {
                request_id: "req_adv_1".into(),
                quest_id: "q_m24_5".into(),
                slot_index: 0,
                stage_index: 20,
                objective_text: "Investigate the square".into(),
            },
            GameCommand::CompleteNativeQuestSlot {
                request_id: "req_comp_1".into(),
                quest_id: "q_m24_5".into(),
                slot_index: 0,
                summary: "Peace restored.".into(),
            },
            GameCommand::GrantSpell {
                request_id: "req_sp_1".into(),
                spell_form_id: "0x0004DEE9".into(),
                spell_name: "Calm".into(),
                reason: "Quest reward".into(),
            },
            GameCommand::GrantShout {
                request_id: "req_sh_1".into(),
                shout_form_id: "0x0006029A".into(),
                shout_name: "Kyne's Peace".into(),
                unlock_words: 1,
                reason: "Herding mastery".into(),
            },
            GameCommand::GrantSkillXp {
                request_id: "req_xp_1".into(),
                skill_name: "Speech".into(),
                xp_amount: 120.0,
                reason: "Diplomacy".into(),
            },
            GameCommand::GrantPerkPoints {
                request_id: "req_pk_1".into(),
                count: 1,
                reason: "Major arc".into(),
            },
            GameCommand::SetFollowPlayer {
                request_id: "req_fl_1".into(),
                actor_id: "0xFF001234".into(),
                actor_name: "Lost Goat".into(),
                enable: true,
                destination_location_id: Some("whiterun".into()),
                activate_to_follow: true,
                combat_ally: false,
            },
        ];
        for c in &cmds {
            let env = Envelope::new(12.0, c.clone());
            let json = serde_json::to_string(&env).expect("serialize M24-5 GameCommand");
            let decoded: Envelope<GameCommand> =
                serde_json::from_str(&json).expect("deserialize M24-5 GameCommand");
            assert_eq!(decoded.body, *c);
        }

        // 2. Process SKSE CommandAcks -> fire all 4 planned M24-5 callbacks live!
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb: Arc<dyn domain::DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone())),
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));

        for (req_id, cmd, detail, data) in [
            (
                "req_bind_1",
                "bind_native_quest_slot",
                "Bound native quest slot 0",
                serde_json::json!({"quest_id": "q_m24_5", "slot_index": 0}),
            ),
            (
                "req_adv_1",
                "advance_native_quest_slot",
                "Advanced slot 0 to stage 20",
                serde_json::json!({"quest_id": "q_m24_5", "slot_index": 0, "stage_index": 20}),
            ),
            (
                "req_sp_1",
                "grant_spell",
                "Learned Spell: Calm",
                serde_json::json!({"spell_form_id": "0x0004DEE9", "spell_name": "Calm"}),
            ),
            (
                "req_fl_1",
                "set_follow_player",
                "Activate Lost Goat to lead them to whiterun.",
                serde_json::json!({"actor_id": "0xFF001234", "activate_to_follow": true}),
            ),
        ] {
            rt.process_game_event(GameEvent::CommandAck {
                request_id: req_id.into(),
                command: cmd.into(),
                success: true,
                detail: detail.into(),
                data,
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn m26_1_canonical_baseid_resolution_hilde_lore_and_gossip_gated_banter() {
        let runtime = build_runtime();

        // 1. Arm AI Life Loop on SessionLoad.
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: String::new(),
                save_name: "Riverwood_M26_1_Test".into(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();

        // 2. Verify Hilde (0x00035533) is seeded in world_pack & KG with rich lore.
        let head0 = runtime.kg.head().await.unwrap().unwrap();
        let hilde = runtime
            .kg
            .get_npc(&head0, &"0x00035533".to_string())
            .await
            .unwrap()
            .expect("Hilde (0x00035533) must be seeded in world_pack.json & KG");
        assert_eq!(hilde.name, "Hilde");
        assert!(!hilde.backstory.is_empty(), "Hilde must have rich backstory");
        assert!(!hilde.motivations.is_empty(), "Hilde must have motivations");
        assert!(!hilde.speech_style.is_empty(), "Hilde must have speech_style");
        assert!(!hilde.social_links.is_empty(), "Hilde must have social_links");

        let make_obs = |ref_id: &str, base_id: Option<&str>, name: &str, dist: f32| {
            domain::NpcLiveAwareness {
                npc_id: ref_id.into(),
                base_form_id: base_id.map(str::to_string),
                voice_type: None,
                npc_name: name.into(),
                location_id: "riverwood".into(),
                is_interior: false,
                can_see_player: true,
                can_hear_player: true,
                detection_level: 80,
                distance_to_player_meters: dist,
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
                updated_game_time: 10.0,
                updated_wall_ms: 0,
            }
        };

        // 3. Feed live Skyrim RefIDs:
        //    - Gerdur RefID 0x00013489 with explicit base_form_id 0x0001347C
        //    - Faendal RefID 0x0001348C with base_form_id None (unique non-generic name fallback -> 0x00013480)
        //    - Hilde RefID 0x00035534 with base_form_id None (unique name fallback -> 0x00035533)
        //    - Generic Whiterun Guard RefID 0x001000F7 (must NOT be aliased)
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 10.0,
                location_id: "riverwood".into(),
                is_interior: false,
                observations: vec![
                    make_obs("0x00013489", Some("0x0001347C"), "Gerdur", 3.0),
                    make_obs("0x0001348C", None, "Faendal", 5.0),
                    make_obs("0x00035534", None, "Hilde", 7.0),
                    make_obs("0x001000F7", None, "Whiterun Guard", 11.0),
                ],
            })
            .await
            .unwrap();

        let circle = runtime.select_economy_circle();
        assert_eq!(circle[0].npc_id, "0x0001347C", "Gerdur RefID must resolve to canonical BaseID");
        assert_eq!(circle[1].npc_id, "0x00013480", "Faendal RefID must resolve via unique name fallback");
        assert_eq!(circle[2].npc_id, "0x00035533", "Hilde RefID must resolve to canonical BaseID");
        assert_eq!(circle[3].npc_id, "0x001000F7", "Generic guard must keep its own RefID");

        // Verify bidirectional outbound translation back to live RefID for SKSE commands.
        assert_eq!(runtime.resolve_outbound_ref_id("0x0001347C"), "0x00013489");
        assert_eq!(runtime.resolve_outbound_ref_id("0x00013480"), "0x0001348C");
        assert_eq!(runtime.resolve_outbound_ref_id("0x00035533"), "0x00035534");

        // Verify ZERO duplicate KG nodes were created for the raw RefIDs, and canonical nodes carry rich lore.
        let head1 = runtime.kg.head().await.unwrap().unwrap();
        assert!(
            runtime.kg.get_npc(&head1, &"0x00013489".to_string()).await.unwrap().is_none(),
            "Raw Gerdur RefID must NOT create a duplicate blank KG node"
        );
        assert!(
            runtime.kg.get_npc(&head1, &"0x0001348C".to_string()).await.unwrap().is_none(),
            "Raw Faendal RefID must NOT create a duplicate blank KG node"
        );
        let gerdur = runtime.kg.get_npc(&head1, &"0x0001347C".to_string()).await.unwrap().unwrap();
        let faendal = runtime.kg.get_npc(&head1, &"0x00013480".to_string()).await.unwrap().unwrap();
        assert!(!gerdur.backstory.is_empty() && !gerdur.motivations.is_empty() && !gerdur.social_links.is_empty());
        assert!(!faendal.backstory.is_empty() && !faendal.motivations.is_empty() && !faendal.social_links.is_empty());

        // 4. Even without a local rumor/event, Small-Talk protocol allows lively everyday banter.
        let tick_empty = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick_empty.ran);
        assert!(
            tick_empty.banter_pair.is_some(),
            "Banter should fire via Small-Talk protocol even without a local rumor"
        );

        // 5. Once a concrete local Riverwood event is recorded, grounded banter FIRES.
        runtime.bump_game_time(10.5);
        let head2 = runtime.kg.head().await.unwrap().unwrap();
        let _ = runtime
            .orchestrator
            .record_world_event(
                &head2,
                WorldEvent {
                    id: "ev_m26_1_riverwood_dragon".into(),
                    event_kind: "dragon_sighting".into(),
                    actor_id: "0x00035533".into(),
                    location_id: "riverwood".into(),
                    game_time: 10.5,
                    summary: "Hilde spotted a black dragon soaring over the southern peaks from Helgen.".into(),
                    significance: 0.9,
                    perception_radius_meters: 50.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(1),
                    reputation_delta: 0.0,
                    witnesses: vec!["0x0001347C".into(), "0x00013480".into(), "0x00035533".into()],
                    involved_factions: vec![],
                },
            )
            .await
            .unwrap();
        let tick_grounded = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick_grounded.ran);
        assert_eq!(
            tick_grounded.banter_pair,
            Some(("0x0001347C".into(), "0x00035533".into())),
            "Grounded banter must fire and rotate away from the previous banter pair"
        );
    }

    #[tokio::test]
    async fn m26_2_glossary_canonicalization_and_player_caused_hud_gating() {
        // Custom mock LLM that emits a Russian worldview opinion with small-model typos
        // ("Витеррун", "Двумеры") AND a negative hud_memory_notice on a background consequence.
        struct TypoWorldviewLlm;
        #[async_trait::async_trait]
        impl domain::LLMPort for TypoWorldviewLlm {
            async fn generate(
                &self,
                _req: domain::LlmRequest,
            ) -> domain::DomainResult<domain::LlmResponse> {
                Ok(domain::LlmResponse {
                    reply_text: r#"{"stance":"В районе Витерруна снова неспокойно из-за Двумеров.","sentiment":"negative","spoken_thought":"Опять Витеррун шумит из-за Двумеров...","hud_memory_notice":"Репутация в Витерруне ухудшена."}"#.to_string(),
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
            fn active_model(&self) -> String {
                "mock-gemma-ru".into()
            }
        }

        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(TypoWorldviewLlm),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        // Set active language to Russian so glossary normalization & prompt injection activate.
        let _ = orch.language_tracker().set_override(Some("ru"));
        let runtime = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));
        let mut cmd_rx = runtime.outbound_cmd_tx.subscribe();

        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: String::new(),
                save_name: "M26_2_Glossary_Test".into(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();

        // Feed Gerdur in Riverwood
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 12.0,
                location_id: "riverwood".into(),
                is_interior: false,
                observations: vec![domain::NpcLiveAwareness {
                    npc_id: "0x00013489".into(),
                    base_form_id: Some("0x0001347C".into()),
                    voice_type: None,
                    npc_name: "Gerdur".into(),
                    location_id: "riverwood".into(),
                    is_interior: false,
                    can_see_player: true,
                    can_hear_player: true,
                    detection_level: 70,
                    distance_to_player_meters: 4.0,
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
                    updated_game_time: 12.0,
                    updated_wall_ms: 0,
                }],
            })
            .await
            .unwrap();

        // Seed a BACKGROUND ConsequenceDirector event (conseq_*) — NOT player-caused!
        runtime.bump_game_time(12.5);
        let head = runtime.kg.head().await.unwrap().unwrap();
        let _ = runtime
            .orchestrator
            .record_world_event(
                &head,
                WorldEvent {
                    id: "conseq_legendary_blade_forged_m26_2".into(),
                    event_kind: "legendary_blade_forged".into(),
                    actor_id: "0x0001347C".into(),
                    location_id: "riverwood".into(),
                    game_time: 12.5,
                    summary: "An ancient blade was forged in Whiterun.".into(),
                    significance: 0.8,
                    perception_radius_meters: 40.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(1),
                    reputation_delta: -5.0,
                    witnesses: vec!["0x0001347C".into()],
                    involved_factions: vec![],
                },
            )
            .await
            .unwrap();

        while cmd_rx.try_recv().is_ok() {}
        let tick = runtime.run_ai_life_tick(true).await.unwrap();
        assert!(tick.ran);
        assert_eq!(tick.worldview_npc.as_deref(), Some("0x0001347C"));

        // 1. Verify NO "memory" HUD command was routed to Skyrim for the passive background consequence!
        let mut saw_memory_hud_cmd = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::DebugOverlayEvent { category, .. } = env.body {
                if category == "memory" {
                    saw_memory_hud_cmd = true;
                }
            }
        }
        assert!(
            !saw_memory_hud_cmd,
            "Passive background WorldviewSynthesizer MUST NOT route spurious memory/reputation HUD notices to Skyrim"
        );

        // 2. Verify unfiltered journal recorded hud_routed: false AND normalized "Витеррун" -> "Вайтран" & "Двумеров" -> "Двемеров"!
        let journal = runtime.journal.lock().unwrap().clone();
        let mem_entry = journal
            .iter()
            .find(|e| e.kind == "overlay_memory")
            .expect("Unfiltered journal must still log overlay_memory for Dashboard/Mobile");
        assert_eq!(
            mem_entry.payload.get("hud_routed"),
            Some(&serde_json::json!(false)),
            "Passive background worldview memory notice must have hud_routed: false"
        );
        assert!(
            mem_entry.summary.contains("Вайтране") && !mem_entry.summary.contains("Витеррун"),
            "Glossary must normalize Витерруне -> Вайтране in memory notice: {}",
            mem_entry.summary
        );
        let wv_entry = journal
            .iter()
            .find(|e| e.kind == "overlay_worldview")
            .expect("Worldview journal entry must exist");
        assert!(
            wv_entry.summary.contains("Вайтрана")
                && wv_entry.summary.contains("Двемеров")
                && !wv_entry.summary.contains("Витеррун")
                && !wv_entry.summary.contains("Двумеров"),
            "Glossary must normalize worldview stance: {}",
            wv_entry.summary
        );

        // 3. Verify abstract "уровень угрозы" metric spam is suppressed from HUD.
        let receivers = runtime
            .push_overlay_event(
                "world",
                "Вайтран",
                "Уровень угрозы в районе Вайтран повышен.",
                "metric",
                12.6,
            )
            .await;
        assert_eq!(receivers, 0, "Abstract threat-level metric spam must not be HUD-routed");
    }

    #[tokio::test]
    async fn m26_3_per_arc_cooldown_batched_couriers_and_auto_native_quests() {
        let runtime = build_runtime();
        let _ = runtime.language_tracker.set_override(Some("ru"));
        let mut cmd_rx = runtime.outbound_cmd_tx.subscribe();

        // Configure 0s global director cooldown, 300s per-arc cooldown, and batch_size = 2.
        let status = runtime.update_sim_cadence(SimCadenceUpdateRequest {
            preset: None,
            world_tick_interval_secs: None,
            courier_cooldown_secs: Some(0),
            director_cooldown_secs: Some(0),
            per_arc_cooldown_secs: Some(300),
            courier_batch_size: Some(2),
            courier_batch_interval_secs: None,
        });
        assert_eq!(status.per_arc_cooldown_secs, 300);
        assert_eq!(status.courier_batch_size, 2);

        // Disable LLM so test is 100% deterministic.
        let mut pol = runtime.consequence_director.policy();
        pol.use_llm = false;
        pol.min_significance = 0.5;
        runtime.consequence_director.update_policy(pol);

        // 1. Trigger Arc A (mine conflict in Riften) -> succeeds & auto-registers native Skyrim quest!
        let sig_a1 = consequence_engine::InboundWorldSignal {
            signal_id: "sig_m26_3_mine_1".into(),
            game_id: "skyrim".into(),
            event_kind: "mine_conflict".into(),
            category: "unrest".into(),
            location_id: "riften".into(),
            location_name: "Riften".into(),
            summary: "Miners clashed with guards outside Riften.".into(),
            primary_actor_id: None,
            primary_actor_name: Some("Brynjolf".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: 10.0,
            metadata: std::collections::HashMap::new(),
        };
        let out_a1 = runtime
            .consequence_director
            .evaluate_signal(&sig_a1, None, None, false)
            .await
            .unwrap();
        let plan_a1 = match out_a1 {
            consequence_engine::EvaluationOutcome::Triggered { plan, .. } => plan,
            other => panic!("Expected Arc A Part 1 to trigger, got {other:?}"),
        };

        // 2. Immediate SAME-ARC follow-up (mine_conflict @ riften) MUST be deferred by per_arc_cooldown_secs
        //    and emit pacing:arc_cooldown_deferred!
        let sig_a2 = consequence_engine::InboundWorldSignal {
            signal_id: "sig_m26_3_mine_2".into(),
            ..sig_a1.clone()
        };
        let out_a2 = runtime
            .consequence_director
            .evaluate_signal(&sig_a2, None, None, false)
            .await
            .unwrap();
        match out_a2 {
            consequence_engine::EvaluationOutcome::Skipped { reason } => {
                assert!(
                    reason.contains("per_arc_cooldown_active"),
                    "Same-arc repeat must be deferred by per_arc_cooldown_secs, got: {reason}"
                );
            }
            other => panic!("Expected same-arc repeat to be skipped, got {other:?}"),
        }

        // 3. Independent Arc B in a DIFFERENT hold (Whiterun) MUST proceed immediately!
        let sig_b1 = consequence_engine::InboundWorldSignal {
            signal_id: "sig_m26_3_whiterun_1".into(),
            game_id: "skyrim".into(),
            event_kind: "legendary_forging".into(),
            category: "craft".into(),
            location_id: "whiterun".into(),
            location_name: "Whiterun".into(),
            summary: "Eorlund forged a skyforge blade in Whiterun.".into(),
            primary_actor_id: None,
            primary_actor_name: Some("Eorlund Gray-Mane".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: 10.1,
            metadata: std::collections::HashMap::new(),
        };
        let out_b1 = runtime
            .consequence_director
            .evaluate_signal(&sig_b1, None, None, false)
            .await
            .unwrap();
        assert!(
            matches!(out_b1, consequence_engine::EvaluationOutcome::Triggered { .. }),
            "Independent hold/arc must proceed immediately even while Arc A is on per-arc cooldown"
        );

        // Verify BindNativeQuestSlot was auto-pushed AND SpawnCourierNote has Russian part suffix "ч.1".
        let mut saw_auto_bind = false;
        let mut saw_part1_ru = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                GameCommand::BindNativeQuestSlot { quest_id, .. }
                    if quest_id == format!("quest_{}", plan_a1.consequence_id) =>
                {
                    saw_auto_bind = true;
                }
                GameCommand::SpawnCourierNote { title, .. } if title.ends_with(" ч.1") => {
                    saw_part1_ru = true;
                }
                _ => {}
            }
        }
        assert!(!saw_auto_bind, "M38: ConsequenceDirector contract defers BindNativeQuestSlot until player opens the courier letter");
        assert!(saw_part1_ru, "Russian courier letter must carry chronological suffix ' ч.1'");

        // 4. Verify autonomous timeout resolution (after +24h deadline) pushes CompleteNativeQuestSlot
        //    AND avoids "Left unanswered" / "inaction" guilt-tripping!
        let resolved = runtime
            .consequence_director
            .run_cascade_cycle(40.0, false)
            .await
            .unwrap()
            .expect("Expired arc must resolve autonomously on cascade cycle");
        assert!(
            !resolved.aftermath_summary.to_lowercase().contains("left unanswered")
                && !resolved.aftermath_summary.to_lowercase().contains("inaction"),
            "Autonomous resolution must not blame player inaction: {}",
            resolved.aftermath_summary
        );
        let mut saw_auto_complete = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::CompleteNativeQuestSlot { .. } = env.body {
                saw_auto_complete = true;
            }
        }
        assert!(
            saw_auto_complete,
            "Autonomous arc timeout resolution must automatically push CompleteNativeQuestSlot"
        );

        // 5. Verify distinct-arc courier batching (batch_size = 2):
        //    Queue 3 letters: 2 from Arc X, 1 from Arc Y, 1 from Arc Z -> flush pops 2 distinct arcs (X + Y),
        //    leaving duplicate Arc X + Arc Z queued for next visit!
        {
            let mut gate = runtime.courier_gate.lock().unwrap();
            gate.cooldown_secs = 0;
            gate.batch_size = 2;
            gate.last_sent_at = None;
            gate.queued.clear();
            let mk = |qid: &str, t: &str| GameCommand::SpawnCourierNote {
                request_id: Some(format!("req_{qid}")),
                quest_id: qid.into(),
                sender: "Courier".into(),
                title: t.into(),
                body: "Body".into(),
                target_location_id: "whiterun".into(),
            };
            gate.queued.push((41.0, "arc_x".into(), mk("qx1", "Arc X ч.1")));
            gate.queued.push((41.1, "arc_x".into(), mk("qx2", "Arc X ч.2")));
            gate.queued.push((41.2, "arc_y".into(), mk("qy1", "Arc Y ч.1")));
            gate.queued.push((41.3, "arc_z".into(), mk("qz1", "Arc Z ч.1")));
        }
        let flushed = runtime.game_stream_adapter.flush_due_couriers().await;
        assert_eq!(flushed, 2, "Batch flush must dispatch exactly batch_size=2 distinct-arc letters");
        let remaining = runtime.courier_gate.lock().unwrap().queued.len();
        assert_eq!(remaining, 2, "Duplicate-arc and overflow letters must remain queued for next visit");
    }

    #[test]
    fn m26_4_skse_base_form_id_and_backup_courier_ack_protocol() {
        // 1. Deserialize SKSE PerceptionPoller wire JSON containing base_form_id.
        let wire_snap = r#"{
            "type": "perception_snapshot",
            "payload": {
                "game_time_hours": 14.5,
                "location_id": "riverwood",
                "is_interior": false,
                "observations": [{
                    "npc_id": "0x00013489",
                    "base_form_id": "0x0001347C",
                    "npc_name": "Gerdur",
                    "location_id": "riverwood",
                    "is_interior": false,
                    "can_see_player": true,
                    "can_hear_player": true,
                    "detection_level": 85,
                    "distance_to_player_meters": 4.2
                }]
            }
        }"#;
        let ev: GameEvent = serde_json::from_str(wire_snap).expect("must deserialize perception_snapshot with base_form_id");
        match ev {
            GameEvent::PerceptionSnapshot { observations, .. } => {
                assert_eq!(observations.len(), 1);
                assert_eq!(observations[0].npc_id, "0x00013489");
                assert_eq!(observations[0].base_form_id.as_deref(), Some("0x0001347C"));
            }
            other => panic!("unexpected event variant: {other:?}"),
        }

        // 2. Deserialize SKSE spawn_courier_note command_ack containing backup_courier_spawned,
        //    courier_mortal, and drop_safe_model.
        let wire_ack = r#"{
            "type": "command_ack",
            "payload": {
                "request_id": "req_courier_m26_4",
                "command": "spawn_courier_note",
                "success": true,
                "detail": "Dispatched mortal backup courier",
                "data": {
                    "courier_id": "0xFF001234",
                    "backup_courier_spawned": true,
                    "courier_mortal": true,
                    "drop_safe_model": "Clutter\\Books\\Note01.nif"
                }
            }
        }"#;
        let ack_ev: GameEvent = serde_json::from_str(wire_ack).expect("must deserialize backup courier command_ack");
        match ack_ev {
            GameEvent::CommandAck { command, success, data, .. } => {
                assert_eq!(command, "spawn_courier_note");
                assert!(success);
                assert_eq!(data.get("backup_courier_spawned"), Some(&serde_json::json!(true)));
                assert_eq!(data.get("courier_mortal"), Some(&serde_json::json!(true)));
                assert_eq!(
                    data.get("drop_safe_model").and_then(|v| v.as_str()),
                    Some(r"Clutter\Books\Note01.nif")
                );
            }
            other => panic!("unexpected event variant: {other:?}"),
        }
    }

    #[tokio::test]
    async fn m27_1_dual_layer_worldsim_and_tamriel_geopolitics_callbacks() {
        let runtime = build_runtime();
        let _ = runtime.ensure_head(1.0).await.unwrap();

        // Disable LLM director so world ticks are fast and 100% deterministic.
        let mut pol = runtime.consequence_director.policy();
        pol.enabled = false;
        runtime.consequence_director.update_policy(pol);

        // 1. Run 5 forced starvation-free world_sim ticks -> 5 distinct settlements covered.
        let mut visited = std::collections::HashSet::new();
        for i in 0..5 {
            let out = runtime
                .run_world_sim_ticker_step(true)
                .await
                .unwrap()
                .expect("world sim output");
            visited.insert(out.event.location_id.clone());
            let _ = i;
        }
        assert_eq!(
            visited.len(),
            5,
            "5 consecutive ticks must visit 5 distinct Skyrim settlements without starvation: {visited:?}"
        );

        // 2. Run Tamriel macro geopolitics tick -> mutates Morrowind<->Skyrim relation & emits geopolitics:macro_event_emitted.
        let geo_out = runtime
            .trigger_geopolitics_tick(15.0)
            .await
            .unwrap()
            .expect("geopolitics output");
        assert_eq!(geo_out.event.event_kind, "ebony_ash_yam_trade_scandal");
        assert!(geo_out.entry_holds.contains(&"windhelm".to_string()));
        assert!(geo_out.relation_after.tension > 30);
    }

    #[tokio::test]
    async fn m27_2_blast_radius_decisions_end_to_end_and_live_callback() {
        let runtime = build_runtime();
        let _ = runtime.ensure_head(12.0).await.unwrap();
        let mut pol = runtime.consequence_director.policy();
        pol.use_llm = false;
        pol.cooldown_secs = 0;
        pol.per_arc_cooldown_secs = 0;
        runtime.consequence_director.update_policy(pol);

        let sig = consequence_engine::InboundWorldSignal {
            signal_id: "sig_m27_2_live".into(),
            game_id: "skyrim".into(),
            event_kind: "ebony_ash_yam_trade_scandal".into(),
            category: "economy".into(),
            location_id: "windhelm".into(),
            location_name: "Windhelm".into(),
            summary: "Great House Redoran seized untaxed ebony shipments bound for Windhelm.".into(),
            primary_actor_id: None,
            primary_actor_name: Some("Ulfric Stormcloak".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: 14.0,
            metadata: std::collections::HashMap::new(),
        };
        let plan = match runtime
            .consequence_director
            .evaluate_signal(&sig, None, None, true)
            .await
            .unwrap()
        {
            consequence_engine::EvaluationOutcome::Triggered { plan, .. } => plan,
            other => panic!("expected triggered plan, got {other:?}"),
        };

        let candidates = vec![
            consequence_engine::DecisionCandidate {
                actor_id: "0x0001414D".into(),
                actor_name: "Ulfric Stormcloak".into(),
                actor_scope: consequence_engine::ActorScope::InSkyrimNpc,
                location_id: "windhelm".into(),
                role: Some("Jarl".into()),
                mood_score: 42,
                motivations: vec!["Protect Windhelm docks".into()],
            },
            consequence_engine::DecisionCandidate {
                actor_id: "macro_house_redoran".into(),
                actor_name: "Great House Redoran".into(),
                actor_scope: consequence_engine::ActorScope::MacroRuler,
                location_id: "windhelm".into(),
                role: Some("Trade Council".into()),
                mood_score: 38,
                motivations: vec!["Enforce Dunmer ebony tariffs".into()],
            },
        ];

        let decisions = runtime
            .consequence_director
            .evaluate_blast_radius_decisions(&plan, &candidates)
            .await
            .unwrap();
        assert_eq!(decisions.len(), 2);
        assert!(decisions.iter().all(|d| d.commit_ref.is_some()));
    }

    #[tokio::test]
    async fn m27_3_scoped_quest_choice_mood_and_fact_vs_rumor_propagation() {
        let runtime = build_runtime();
        let _ = runtime.ensure_head(10.0).await.unwrap();

        // A Lovely Letter: Player sides with Faendal (0x00013480) over Sven (0x0001347F),
        // informing Camilla Valerius (0x0001347B). Gerdur (0x0001347C) is an uninvolved bystander!
        runtime
            .process_game_event(GameEvent::QuestChoiceRecorded {
                quest_id: "Favor110".into(),
                branch_id: "sided_with_faendal".into(),
                summary: "Player helped Faendal expose Sven's forged letter to Camilla.".into(),
                involved_npcs: vec![
                    domain::protocol::QuestChoiceParticipantImpact {
                        npc_id: "0x00013480".into(), // Faendal
                        mood_delta: 25,
                        relationship_delta: 20.0,
                        personal_note: "Grateful for winning Camilla's favor".into(),
                    },
                    domain::protocol::QuestChoiceParticipantImpact {
                        npc_id: "0x0001347F".into(), // Sven
                        mood_delta: -25,
                        relationship_delta: -25.0,
                        personal_note: "Humiliated after forged letter exposed".into(),
                    },
                ],
                location_id: "riverwood".into(),
                game_time_hours: 12.0,
            })
            .await
            .unwrap();

        let head = runtime.kg.head().await.unwrap().expect("head");
        let faendal = runtime
            .kg
            .query_for_npc(&head, &"0x00013480".into(), 12.0)
            .await
            .unwrap();
        let sven = runtime
            .kg
            .query_for_npc(&head, &"0x0001347F".into(), 12.0)
            .await
            .unwrap();
        let gerdur = runtime
            .kg
            .query_for_npc(&head, &"0x0001347C".into(), 12.0)
            .await
            .unwrap();

        assert_eq!(faendal.npc_profile.as_ref().unwrap().mood_score, 75);
        assert_eq!(sven.npc_profile.as_ref().unwrap().mood_score, 25);
        assert_eq!(gerdur.npc_profile.as_ref().unwrap().mood_score, 50);

        // Strict INV-1: Faendal & Sven hold [FACT]; uninvolved bystander Gerdur knows NOTHING yet!
        assert!(faendal.nodes.iter().any(|n| n.label.contains("Favor110")));
        assert!(sven.nodes.iter().any(|n| n.label.contains("Favor110")));
        assert!(
            !gerdur.nodes.iter().any(|n| n.label.contains("Favor110")),
            "uninvolved Riverwood bystander Gerdur must NOT know quest choice before rumor spread (INV-1)"
        );

        // Verify get_emotional_state MCP tool returns qualitative mood (no raw numbers).
        use domain::WorldActionMCPPort;
        let mcp = adapter_mcp_world::PortableWorldMcpAdapter::new(vec![]);
        let scene = domain::SceneContext {
            location_id: "riverwood".into(),
            game_time_hours: 12.0,
            weather: None,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        };
        let cmd = mcp
            .validate_and_translate(
                faendal.npc_profile.as_ref().unwrap(),
                &scene,
                &domain::ToolCall {
                    id: "call_mood_1".into(),
                    name: "get_emotional_state".into(),
                    arguments: serde_json::json!({}),
                },
            )
            .await
            .unwrap();
        match cmd {
            GameCommand::ExecuteWorldAction { args, .. } => {
                let state = args
                    .get("emotional_state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                assert!(state.contains("content"), "expected qualitative happy mood, got: {state}");
                assert!(!state.contains("75"), "must not expose raw number");
            }
            other => panic!("expected ExecuteMcpAction, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn m27_4_arrival_aware_visible_scene_and_player_jail_tracking() {
        let runtime = build_runtime();
        let _ = runtime.ensure_head(10.0).await.unwrap();
        let mut cmd_rx = runtime.outbound_cmd_tx.subscribe();

        // 1. Player is in Riverwood; stage a Visibility::Visible skirmish in Whiterun.
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "riverwood".into(),
                game_time_hours: 10.0,
            })
            .await
            .unwrap();
        runtime.pending_scenarios.enqueue(
            "whiterun",
            10.2,
            consequence_engine::GameDirective::SpawnSkirmish {
                encounter_id: "enc_m27_4_brawl".into(),
                location_id: "whiterun".into(),
                side_a_archetype_id: "bandit".into(),
                side_a_count: 2,
                side_a_label: Some("Rowdy Brawlers".into()),
                side_b_archetype_id: "whiterun_guard".into(),
                side_b_count: 2,
                side_b_label: Some("Whiterun Watch".into()),
                summary: "Rowdy tavern brawl erupted in Whiterun".into(),
            },
        );
        // Must stay queued while player is still in Riverwood!
        assert_eq!(runtime.pending_scenarios.snapshot().get("whiterun").map(|v| v.len()), Some(1));
        while cmd_rx.try_recv().is_ok() {}

        // 2. Player arrives in Whiterun -> immediately materializes SpawnSkirmish & emits scene:arrival_materialized!
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "whiterun".into(),
                game_time_hours: 11.0,
            })
            .await
            .unwrap();
        assert!(runtime.pending_scenarios.snapshot().is_empty());
        let mut saw_skirmish = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if matches!(env.body, GameCommand::SpawnSkirmish { .. }) {
                saw_skirmish = true;
            }
        }
        assert!(saw_skirmish, "LocationEntered(whiterun) must materialize staged SpawnSkirmish command");

        // 3. PlayerJailEvent: Jailed -> ServedTime -> Escaped, emitting crime:jail_event_recorded & [FACT] grants.
        runtime
            .process_game_event(GameEvent::PlayerJailEvent {
                kind: domain::protocol::JailEventKind::ServedTime,
                hold_id: "whiterun".into(),
                bounty_paid: 0,
                days_jailed: 3,
                witnesses: vec!["0x00013BA3".into()],
                game_time_hours: 14.0,
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::PlayerJailEvent {
                kind: domain::protocol::JailEventKind::Escaped,
                hold_id: "markarth".into(),
                bounty_paid: 0,
                days_jailed: 1,
                witnesses: vec!["0x0001338B".into()],
                game_time_hours: 16.0,
            })
            .await
            .unwrap();

        let head = runtime.kg.head().await.unwrap().expect("head");
        let guard_view = runtime
            .kg
            .query_for_npc(&head, &"0x00013BA3".into(), 14.0)
            .await
            .unwrap();
        assert!(
            guard_view.nodes.iter().any(|n| n.label.contains("player_served_sentence")),
            "direct witness must hold [FACT] grant for player honest sentence completion"
        );
    }

    #[tokio::test]
    async fn m28_3_spatial_audio_command_serialization_and_callback() {
        let runtime = build_runtime();
        let mut rx = runtime.subscribe_outbound_commands();

        let speak_cmd = GameCommand::NpcSpeak {
            npc_id: "0x0002BF9E".into(),
            text: "Watch the skies, traveler.".into(),
            audio_path: Some("C:\\Temp\\skyrim_ai_tts\\ralof_01.wav".into()),
            voice_profile: Some(domain::VoiceProfile {
                voice_id: "mvp_male".into(),
                race: "Nord".into(),
                gender: "Male".into(),
                pitch: 1.0,
                clone_reference_path: None,
            }),
            duration_ms: 1850,
            listener_npc_id: None,
        };
        let speak_json = serde_json::to_string(&speak_cmd).unwrap();
        assert!(speak_json.contains("\"type\":\"npc_speak\""));
        assert!(speak_json.contains("\"audio_path\":\"C:\\\\Temp\\\\skyrim_ai_tts\\\\ralof_01.wav\""));

        let ambient_cmd = GameCommand::NpcSpeakAmbient {
            request_id: "req_amb_m28_3".into(),
            voice_profile: None,
            npc_id: "0x00013480".into(),
            npc_name: "Faendal".into(),
            text: "A quiet day in Riverwood.".into(),
            audio_path: Some("C:\\Temp\\skyrim_ai_tts\\faendal_01.wav".into()),
            duration_ms: 1400,
            spatial_3d: true,
            listener_npc_id: None,
        };
        let ambient_json = serde_json::to_string(&ambient_cmd).unwrap();
        assert!(ambient_json.contains("\"type\":\"npc_speak_ambient\""));
        assert!(ambient_json.contains("\"audio_path\":\"C:\\\\Temp\\\\skyrim_ai_tts\\\\faendal_01.wav\""));
        assert!(ambient_json.contains("\"spatial_3d\":true"));

        let r1 = runtime.push_game_command(speak_cmd).await;
        let r2 = runtime.push_game_command(ambient_cmd).await;
        assert_eq!(r1, 1);
        assert_eq!(r2, 1);
        let env1 = rx.try_recv().unwrap();
        let env2 = rx.try_recv().unwrap();
        assert!(matches!(env1.body, GameCommand::NpcSpeak { audio_path: Some(_), .. }));
        assert!(matches!(env2.body, GameCommand::NpcSpeakAmbient { audio_path: Some(_), spatial_3d: true, .. }));
    }

    #[tokio::test]
    async fn m32_2_daily_rumor_cron_steps_whiterun_murder_day1_day2_day3_and_streams_road_pulses() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let bus = Arc::new(KgActivityBus::new());
        let mut bus_rx = bus.subscribe();
        let raw_kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            domain::ObservingKnowledgeGraph::new(raw_kg, bus.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let runtime = Arc::new(
            SidecarRuntime::new(wp, kg, orch, cb)
                .with_kg_activity_bus(bus)
                .with_rumor_propagation_mode(domain::RumorPropagationMode::DailyCron),
        );
        let mut cmd_rx = runtime.subscribe_outbound_commands();

        // Day 0 (t = 10.0h): witnessed murder by player in Whiterun.
        runtime
            .process_game_event(GameEvent::ActorDeath {
                victim_id: "0x0001A683".into(),
                victim_name: "Nazeem".into(),
                killer_id: "player".into(),
                location_id: "whiterun".into(),
                game_time_hours: 10.0,
                witnesses: vec!["0x0001A677".into()],
            })
            .await
            .unwrap();

        // Push SetTimescale dev command (journal#626).
        while cmd_rx.try_recv().is_ok() {}
        let pushed = runtime
            .push_game_command(GameCommand::SetTimescale {
                request_id: "req_ts_m32".into(),
                timescale: 3600.0,
            })
            .await;
        assert_eq!(pushed, 1);
        let ts_env = cmd_rx.try_recv().unwrap();
        assert!(matches!(ts_env.body, GameCommand::SetTimescale { timescale, .. } if (timescale - 3600.0).abs() < 0.1));

        // Still Day 0 (t = 22.0h): no daily cron tick yet.
        let t0 = runtime.run_daily_rumor_cron_if_needed(22.0).await.unwrap();
        assert!(t0.is_empty(), "cron must not fire before Day +1 boundary");

        // Drain Day 0 KG pulses.
        while bus_rx.try_recv().is_ok() {}

        // Day +1 (t = 24.0h): Hop-1 neighbors of Whiterun (including Riverwood) light up with road edge.
        let t1 = runtime.run_daily_rumor_cron_if_needed(24.0).await.unwrap();
        assert_eq!(t1.len(), 1);
        assert_eq!(t1[0].day_index, 1);
        assert!(t1[0].reached_locations.contains(&"riverwood".to_string()));
        assert!(t1[0].reached_locations.contains(&"windhelm".to_string()));
        assert!(!t1[0].reached_locations.contains(&"solitude".to_string()));
        assert!(
            t1[0].road_hops.contains(&("whiterun".to_string(), "riverwood".to_string())),
            "expected road hop (whiterun -> riverwood), got {:?}",
            t1[0].road_hops
        );

        let mut saw_road_pulse = false;
        while let Ok(ev) = bus_rx.try_recv() {
            if ev.op == domain::KgActivityOp::Write
                && ev.edge_pairs.contains(&("whiterun".to_string(), "riverwood".to_string()))
            {
                saw_road_pulse = true;
            }
        }
        assert!(saw_road_pulse, "expected KgActivityBus Write pulse with (whiterun, riverwood) road edge on Day +1");

        // Day +2 (t = 48.0h): Hop-2 settlements (Solitude, Markarth, Raven Rock).
        let t2 = runtime.run_daily_rumor_cron_if_needed(48.0).await.unwrap();
        assert_eq!(t2.len(), 1);
        assert_eq!(t2[0].day_index, 2);
        assert!(t2[0].reached_locations.contains(&"solitude".to_string()));
        assert!(t2[0].reached_locations.contains(&"markarth".to_string()));
        assert!(t2[0].reached_locations.contains(&"raven_rock".to_string()));
        assert!(!t2[0].reached_locations.contains(&"falkreath".to_string()));

        // Day +3 (t = 72.0h): Hop-3 settlements (Falkreath, Tel Mithryn).
        let t3 = runtime.run_daily_rumor_cron_if_needed(72.0).await.unwrap();
        assert_eq!(t3.len(), 1);
        assert_eq!(t3[0].day_index, 3);
        assert!(t3[0].reached_locations.contains(&"falkreath".to_string()));
        assert!(t3[0].reached_locations.contains(&"tel_mithryn".to_string()));
    }

    #[tokio::test]
    async fn m34_1_persistent_per_npc_chat_history_and_dialogue_priority_pause() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let sessions = Arc::new(domain::NpcConversationStore::in_memory(24));
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_npc_sessions(sessions.clone())
            .with_debug_callback(cb.clone()),
        );
        let runtime = Arc::new(SidecarRuntime::new(wp.clone(), kg.clone(), orch.clone(), cb.clone()));

        // 1. Talk to Irileth (NPC A), then switch to Belethor (NPC B), then return to Irileth.
        let _ = runtime
            .open_active_dialogue("0x00013BB8".into(), "Irileth".into(), "whiterun".into(), 10.0)
            .await;
        assert!(runtime.is_player_in_active_dialogue());

        // Background AI life tick must pause while player is in active dialogue!
        runtime.arm_life_loop("m34_save", "c0").await;
        let paused = runtime.run_ai_life_tick(false).await.unwrap();
        assert!(!paused.ran);
        assert_eq!(paused.reason, "paused_for_active_player_dialogue");

        let _ = runtime.append_active_dialogue_turn(
            "0x00013BB8",
            "Irileth",
            "whiterun",
            "Как дела в Драконьем Пределе?",
            "speech",
            "Всё под контролем, ярл в безопасности.",
            None,
            10.1,
        );
        sessions.append_turns(
            "0x00013BB8",
            "c0",
            10.1,
            vec![
                domain::LlmMessage::User {
                    content: "Как дела в Драконьем Пределе?".into(),
                },
                domain::LlmMessage::Assistant {
                    content: Some("Всё под контролем, ярл в безопасности.".into()),
                    tool_calls: vec![],
                },
            ],
        );

        let b_sess = runtime
            .open_active_dialogue("0x00013BA1".into(), "Belethor".into(), "whiterun".into(), 10.5)
            .await;
        assert!(b_sess.messages.is_empty());

        let a_back = runtime
            .open_active_dialogue("0x00013BB8".into(), "Irileth".into(), "whiterun".into(), 11.0)
            .await;
        assert_eq!(a_back.messages.len(), 2);
        assert_eq!(a_back.messages[0].text, "Как дела в Драконьем Пределе?");
        assert_eq!(a_back.messages[1].text, "Всё под контролем, ярл в безопасности.");

        // 2. Simulate sidecar restart (fresh SidecarRuntime sharing the same durable NpcConversationStore).
        let fresh_runtime = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));
        let hydrated = fresh_runtime
            .open_active_dialogue("0x00013BB8".into(), "Irileth".into(), "whiterun".into(), 12.0)
            .await;
        assert_eq!(hydrated.messages.len(), 2, "fresh runtime must hydrate chat history from NpcConversationStore");
        assert_eq!(hydrated.messages[0].sender, "player");
        assert_eq!(hydrated.messages[1].sender, "npc");
    }

    #[tokio::test]
    async fn m35_4_opening_courier_letters_binds_and_advances_native_quest_slots() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));

        // 1. Opening a regular vanilla book must NOT bind a native quest slot.
        let vanilla = rt
            .process_game_event(GameEvent::BookOpened {
                form_id: "0x0001AFC5".into(),
                title: "The Lusty Argonian Maid".into(),
                is_custom_courier_note: false,
                game_time_hours: 10.0,
            })
            .await
            .expect("vanilla book ok");
        assert!(
            !vanilla.iter().any(|c| matches!(c, GameCommand::BindNativeQuestSlot { .. })),
            "vanilla book must not bind a native quest slot"
        );

        // 2. Opening courier letter Part 1 binds a new native quest slot (stage 10).
        let p1 = rt
            .process_game_event(GameEvent::BookOpened {
                form_id: "0xFF001101".into(),
                title: "Вести из Морфала ч.1".into(),
                is_custom_courier_note: true,
                game_time_hours: 10.5,
            })
            .await
            .expect("courier letter p1 ok");
        let bound_slot = p1
            .iter()
            .find_map(|c| match c {
                GameCommand::BindNativeQuestSlot {
                    slot_index, title, ..
                } => Some((*slot_index, title.clone())),
                _ => None,
            })
            .expect("expected BindNativeQuestSlot on opening courier letter ч.1");
        assert_eq!(bound_slot.0, 0);
        assert_eq!(bound_slot.1, "Вести из Морфала");

        // 3. Re-opening the same letter ч.1 is idempotent (no duplicate bind or advance).
        let p1_again = rt
            .process_game_event(GameEvent::BookOpened {
                form_id: "0xFF001101".into(),
                title: "Вести из Морфала ч.1".into(),
                is_custom_courier_note: true,
                game_time_hours: 10.6,
            })
            .await
            .expect("re-open p1 ok");
        assert!(p1_again.is_empty(), "re-opening identical letter must be a no-op");

        // 4. Opening follow-up letter ч.2 advances the SAME native quest slot to stage 20.
        let p2 = rt
            .process_game_event(GameEvent::BookOpened {
                form_id: "0xFF001102".into(),
                title: "Вести из Морфала ч.2".into(),
                is_custom_courier_note: true,
                game_time_hours: 11.0,
            })
            .await
            .expect("courier letter p2 ok");
        let adv = p2
            .iter()
            .find_map(|c| match c {
                GameCommand::AdvanceNativeQuestSlot {
                    slot_index,
                    stage_index,
                    ..
                } => Some((*slot_index, *stage_index)),
                _ => None,
            })
            .expect("expected AdvanceNativeQuestSlot on opening follow-up letter ч.2");
        assert_eq!(adv, (0, 20));
    }

    #[tokio::test]
    async fn m36_2_private_quest_stage_zero_witnesses_isolated_from_city_npcs() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg.clone(), orch, cb));

        // 1. Private dungeon quest completion (Bleak Falls Barrow) with ZERO witnesses.
        rt.process_game_event(GameEvent::QuestStageChanged {
            quest_id: "0x000D0800".into(),
            stage: 100,
            location_id: "whiterun".into(),
            game_time_hours: 15.0,
            summary: "Quest 'Bleak Falls Barrow' (0x000D0800) advanced to stage 100".into(),
            witnesses: vec![],
            quest_name: Some("Bleak Falls Barrow".into()),
            quest_type: Some("MainQuest".into()),
            is_completed: true,
        })
        .await
        .expect("quest stage ok");

        let head = rt.ensure_head(15.0).await.unwrap();
        let events = kg.list_world_events(&head).await.unwrap();
        let ev = events
            .iter()
            .find(|e| e.id == "ev_quest_0x000D0800_100")
            .expect("quest event recorded");
        assert_eq!(
            ev.propagation_radius,
            PropagationRadius::WitnessesOnly,
            "unmapped quest stage must be strictly WitnessesOnly (INV-1)"
        );
        assert!(
            !ev.summary.to_ascii_lowercase().contains("quest")
                && !ev.summary.to_ascii_lowercase().contains("stage"),
            "event summary must use in-world phrasing, got: {}",
            ev.summary
        );

        // 2. Whiterun merchant Belethor (0x00013BA1) must remain 100% blind to Bleak Falls Barrow.
        let belethor_view = kg
            .query_for_npc(&head, &"0x00013BA1".into(), 15.0)
            .await
            .unwrap();
        assert!(
            !belethor_view
                .nodes
                .iter()
                .any(|n| n.id == "ev_quest_0x000D0800_100" || n.summary.contains("Bleak Falls Barrow")),
            "INV-1 violation: Belethor learned about zero-witness Bleak Falls Barrow!"
        );
    }

    #[tokio::test]
    async fn m50_3_stale_dialogue_eviction_addressed_public_routing_and_auto_arm() {
        let runtime = build_runtime();

        // 1. Hot-restarted sidecar starts unarmed, then auto-arms on first live PerceptionSnapshot
        //    when a live Skyrim SE WS client is connected.
        assert!(!runtime.ai_life_status().armed);
        runtime.connected_clients.fetch_add(1, Ordering::SeqCst);
        let mk_obs = |id: &str, name: &str, dist: f32| domain::NpcLiveAwareness {
            npc_id: id.into(),
            base_form_id: None,
            voice_type: None,
            npc_name: name.into(),
            location_id: "whiterun".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 80,
            distance_to_player_meters: dist,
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
            updated_game_time: 14.0,
            updated_wall_ms: 0,
        };
        runtime
            .process_game_event(GameEvent::PerceptionSnapshot {
                game_time_hours: 14.0,
                location_id: "whiterun".into(),
                is_interior: true,
                observations: vec![
                    mk_obs("0x0001A677", "Ярл Балгруф Старший", 4.0),
                    mk_obs("0x000D16DD", "Герда", 2.5),
                    mk_obs("0x000C247E", "Служанка", 3.0),
                ],
            })
            .await
            .unwrap();
        assert!(
            runtime.ai_life_status().armed,
            "PerceptionSnapshot with live NPCs must auto-arm ai_life on hot restart"
        );

        // 2. Open stale active_dialogue on Delphine in Riverwood -> validated_active_dialogue() evicts it!
        runtime
            .open_active_dialogue(
                "0x00013485".into(),
                "Дельфина".into(),
                "riverwood".into(),
                13.5,
            )
            .await;
        assert!(runtime.is_player_in_active_dialogue());
        let validated = runtime.validated_active_dialogue().await;
        assert!(
            validated.is_none(),
            "stale Delphine session in Riverwood must be auto-cleared when player is in Whiterun"
        );
        assert!(!runtime.is_player_in_active_dialogue());

        // 3. Re-open Delphine in Riverwood -> LocationEntered('whiterun') must also clear it immediately
        runtime
            .open_active_dialogue(
                "0x00013485".into(),
                "Дельфина".into(),
                "riverwood".into(),
                13.8,
            )
            .await;
        runtime
            .process_game_event(GameEvent::LocationEntered {
                location_id: "whiterun".into(),
                game_time_hours: 14.1,
            })
            .await
            .unwrap();
        assert!(!runtime.is_player_in_active_dialogue());

        // 4. Addressed-NPC public selection: "Привет, Ярл" -> ONLY Jarl Balgruuf; "Привет, Герда" -> ONLY Gerda
        let circle = vec![
            EconomyCircleNpc {
                npc_id: "0x000D16DD".into(),
                npc_name: "Герда".into(),
                location_id: "whiterun".into(),
                distance_meters: 2.5,
            },
            EconomyCircleNpc {
                npc_id: "0x000C247E".into(),
                npc_name: "Служанка".into(),
                location_id: "whiterun".into(),
                distance_meters: 3.0,
            },
            EconomyCircleNpc {
                npc_id: "0x0001A677".into(),
                npc_name: "Ярл Балгруф Старший".into(),
                location_id: "whiterun".into(),
                distance_meters: 4.0,
            },
        ];

        let (jarl_pick, jarl_direct) =
            SidecarRuntime::rank_addressed_public_responders(circle.clone(), "Привет, Ярл, как дела?");
        assert!(jarl_direct);
        assert_eq!(jarl_pick.len(), 1);
        assert_eq!(jarl_pick[0].npc_id, "0x0001A677");

        let (gerda_pick, gerda_direct) =
            SidecarRuntime::rank_addressed_public_responders(circle.clone(), "Привет, Герда, Ярл тебя уволил!");
        assert!(gerda_direct);
        assert_eq!(gerda_pick.len(), 1);
        assert_eq!(gerda_pick[0].npc_id, "0x000D16DD");

        // Unaddressed crowd shout still picks up to 2 closest
        let (crowd_pick, crowd_direct) =
            SidecarRuntime::rank_addressed_public_responders(circle, "Всем добрый вечер!");
        assert!(!crowd_direct);
        assert_eq!(crowd_pick.len(), 2);

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "dialogue:proximity_routing_verified",
                "text": "M50-3 verified: stale Delphine Riverwood session auto-cleared in Whiterun, addressed-NPC public routing selects single target (Jarl -> 0x0001A677, Gerda -> 0x000D16DD), and PerceptionSnapshot auto-arms ai_life on hot restart."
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
    async fn m52_2_physical_approach_gate_holds_speech_until_ack_and_prefetches() {
        let runtime = build_runtime();
        runtime.connected_clients.fetch_add(1, Ordering::SeqCst);
        let mut cmd_rx = runtime.subscribe_outbound_commands();

        // 1. Direct TalkToNpc without explicit ApproachActor -> auto-approach MUST push ApproachActor(pace="run")
        //    and strictly hold NpcSpeakAmbient until GameEvent::CommandAck("approach_actor", ok=true) arrives!
        let plan = domain::parse_action_graph_plan(
            "0x00013BA1",
            &serde_json::json!({
                "goal": "Run to Ralof and ask him urgently",
                "steps": [
                    {
                        "id": "ask_ralof",
                        "kind": "talk_to_npc",
                        "target": "Ralof",
                        "topic": "Urgent rumor",
                        "question": "Did the Jarl really order this?",
                        "on_fail": "fallback_wait"
                    },
                    {
                        "id": "fallback_wait",
                        "kind": "wait_seconds",
                        "seconds": 1
                    }
                ]
            }),
            0,
        )
        .unwrap();

        let rt_clone = runtime.clone();
        let exec_task = tokio::spawn(async move {
            rt_clone.execute_action_pipeline(plan, "whiterun").await
        });

        // Wait for ApproachActor command to be pushed
        let approach_req_id = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(env) = cmd_rx.recv().await
                    && let GameCommand::ApproachActor {
                        request_id,
                        pace,
                        stop_distance_m,
                        ..
                    } = env.body
                {
                    assert_eq!(pace, "run");
                    assert!(stop_distance_m <= 2.0);
                    return request_id;
                }
            }
        })
        .await
        .expect("ApproachActor command must be dispatched first");

        // Wait 120ms while NPC is still physically walking: ZERO NpcSpeakAmbient may be pushed yet!
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let mut premature_speech = 0usize;
        while let Ok(env) = cmd_rx.try_recv() {
            if matches!(
                env.body,
                GameCommand::NpcSpeakAmbient { .. } | GameCommand::NpcSpeak { .. }
            ) {
                premature_speech += 1;
            }
        }
        assert_eq!(
            premature_speech, 0,
            "M52-2 invariant: ZERO speech may play before physical approach CommandAck arrives!"
        );

        // Now deliver SKSE CommandAck("approach_actor", success=true) -> pre-rendered speech unlocks immediately!
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: approach_req_id,
                command: "approach_actor".into(),
                success: true,
                detail: "Arrived at 1.7m".into(),
                data: serde_json::json!({ "distance_m": 1.7 }),
            })
            .await
            .unwrap();

        let rec = exec_task
            .await
            .unwrap()
            .expect("pipeline must complete after CommandAck");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec.executed_nodes.len(), 1);
        assert!(rec.executed_nodes[0].ok);

        let mut unlocked_speech = 0usize;
        while let Ok(env) = cmd_rx.try_recv() {
            if matches!(
                env.body,
                GameCommand::NpcSpeakAmbient { .. } | GameCommand::NpcSpeak { .. }
            ) {
                unlocked_speech += 1;
            }
        }
        assert!(
            unlocked_speech >= 1,
            "pre-rendered speech must unlock immediately after approach CommandAck!"
        );

        // 2. ApproachActor failure (ok=false) must route cleanly to on_fail with ZERO speech!
        let plan_fail = domain::parse_action_graph_plan(
            "0x00013BA1",
            &serde_json::json!({
                "goal": "Try approaching unreachable target",
                "steps": [
                    {
                        "id": "walk_fail",
                        "kind": "approach_actor",
                        "target": "Ralof",
                        "pace": "sprint",
                        "on_ok": "talk_never",
                        "on_fail": "fallback_note"
                    },
                    {
                        "id": "talk_never",
                        "kind": "talk_to_npc",
                        "target": "Ralof",
                        "topic": "Should not run",
                        "question": "Should not run"
                    },
                    {
                        "id": "fallback_note",
                        "kind": "wait_seconds",
                        "seconds": 1
                    }
                ]
            }),
            0,
        )
        .unwrap();
        let rt_fail = runtime.clone();
        let fail_task = tokio::spawn(async move {
            rt_fail.execute_action_pipeline(plan_fail, "whiterun").await
        });
        let fail_req_id = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(env) = cmd_rx.recv().await
                    && let GameCommand::ApproachActor { request_id, pace, .. } = env.body
                {
                    assert_eq!(pace, "sprint");
                    return request_id;
                }
            }
        })
        .await
        .expect("sprint ApproachActor dispatched");
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: fail_req_id,
                command: "approach_actor".into(),
                success: false,
                detail: "Blocked by locked door".into(),
                data: serde_json::json!({}),
            })
            .await
            .unwrap();
        let rec_fail = fail_task.await.unwrap().unwrap();
        assert_eq!(rec_fail.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec_fail.executed_nodes.len(), 2);
        assert!(!rec_fail.executed_nodes[0].ok);
        assert_eq!(rec_fail.executed_nodes[1].node_id, "fallback_note");

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:physical_approach_gate_verified",
                "text": "M52-2 verified: zero premature speech before approach_actor CommandAck, parallel dialogue/TTS pre-render unlocked immediately on arrival, and ok=false routed cleanly to on_fail."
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
    async fn m54_3_approach_object_ack_gate_then_pickup_item_e2e() {
        let runtime = build_runtime();
        runtime
            .process_game_event(GameEvent::SessionLoad {
                commit_id: "root".into(),
                save_name: "m54_3_test".into(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();

        let mut cmd_rx = runtime.subscribe_outbound_commands();
        runtime.connected_clients.fetch_add(1, Ordering::SeqCst);

        // 1. Happy path: ApproachObject -> wait CommandAck -> PickupItem -> CommandAck
        let plan = domain::parse_action_graph_plan(
            "0x00013BA1",
            &serde_json::json!({
                "goal": "Walk to dropped Iron Dagger and pick it up",
                "steps": [
                    {
                        "id": "walk_obj",
                        "kind": "approach_object",
                        "item_ref_id": "0xFF001234",
                        "item_name": "Iron Dagger",
                        "pace": "walk"
                    },
                    {
                        "id": "grab_obj",
                        "kind": "pickup_item",
                        "item_ref_id": "0xFF001234",
                        "item_name": "Iron Dagger"
                    }
                ]
            }),
            0,
        )
        .unwrap();

        let rt_clone = runtime.clone();
        let exec_task = tokio::spawn(async move {
            rt_clone.execute_action_pipeline(plan, "whiterun").await
        });

        let approach_req_id = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(env) = cmd_rx.recv().await
                    && let GameCommand::ApproachObject {
                        request_id,
                        item_ref_id,
                        pace,
                        ..
                    } = env.body
                {
                    assert_eq!(item_ref_id, "0xFF001234");
                    assert_eq!(pace, "walk");
                    return request_id;
                }
            }
        })
        .await
        .expect("ApproachObject command must be dispatched first");

        // Strictly zero premature PickupItem while NPC is still walking!
        let premature = tokio::time::timeout(std::time::Duration::from_millis(150), cmd_rx.recv()).await;
        assert!(
            premature.is_err(),
            "PickupItem must NOT be dispatched before ApproachObject CommandAck arrives!"
        );

        // Simulate SKSE arrival CommandAck
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: approach_req_id,
                command: "approach_object".into(),
                success: true,
                detail: "Gerda reached Iron Dagger".into(),
                data: serde_json::json!({ "distance_m": 1.1 }),
            })
            .await
            .unwrap();

        // PickupItem must arrive immediately after arrival
        let pickup_req_id = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(env) = cmd_rx.recv().await
                    && let GameCommand::PickupItem {
                        request_id,
                        item_ref_id,
                        item_name,
                        ..
                    } = env.body
                {
                    assert_eq!(item_ref_id, "0xFF001234");
                    assert_eq!(item_name, "Iron Dagger");
                    return request_id;
                }
            }
        })
        .await
        .expect("PickupItem must be dispatched immediately after ApproachObject CommandAck");

        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: pickup_req_id,
                command: "pickup_item".into(),
                success: true,
                detail: "Gerda picked up Iron Dagger".into(),
                data: serde_json::json!({ "distance_m": 1.1 }),
            })
            .await
            .unwrap();

        let rec = exec_task.await.unwrap().unwrap();
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec.executed_nodes.len(), 2);
        assert!(rec.executed_nodes[0].ok);
        assert!(rec.executed_nodes[1].ok);

        // 2. Telekinetic rejection path: PickupItem returns ok=false ("too_far") -> routes to on_fail
        let plan_too_far = domain::parse_action_graph_plan(
            "0x00013BA1",
            &serde_json::json!({
                "goal": "Try telekinetic pickup",
                "steps": [
                    {
                        "id": "grab_far",
                        "kind": "pickup_item",
                        "item_ref_id": "0xFF009999",
                        "item_name": "Far Sword",
                        "on_fail": "fallback_wait"
                    },
                    {
                        "id": "fallback_wait",
                        "kind": "wait_seconds",
                        "seconds": 1
                    }
                ]
            }),
            0,
        )
        .unwrap();
        let rt_far = runtime.clone();
        let far_task = tokio::spawn(async move {
            rt_far.execute_action_pipeline(plan_too_far, "whiterun").await
        });
        let far_req_id = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let Ok(env) = cmd_rx.recv().await
                    && let GameCommand::PickupItem { request_id, .. } = env.body
                {
                    return request_id;
                }
            }
        })
        .await
        .expect("PickupItem dispatched");
        runtime
            .process_game_event(GameEvent::CommandAck {
                request_id: far_req_id,
                command: "pickup_item".into(),
                success: false,
                detail: "too_far".into(),
                data: serde_json::json!({ "distance_m": 8.4 }),
            })
            .await
            .unwrap();
        let rec_far = far_task.await.unwrap().unwrap();
        assert_eq!(rec_far.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec_far.executed_nodes.len(), 2);
        assert!(!rec_far.executed_nodes[0].ok);
        assert_eq!(rec_far.executed_nodes[1].node_id, "fallback_wait");
    }

    #[tokio::test]
    async fn m54_4_npc_authored_quests_role_and_trust_gating_e2e() {
        let runtime = build_runtime();
        let head = runtime.ensure_head(10.0).await.unwrap();

        // Seed Jarl Balgruuf (RulerOrCommander, trust 5.0 initially) & Adrianne (MerchantOrArtisan, trust 5.0)
        let jarl = domain::NpcProfile {
            id: "0x0001A677".into(),
            name: "Jarl Balgruuf".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "whiterun".into(),
            factions: vec!["whiterun_court".into()],
            traits: vec!["jarl".into(), "ruler".into()],
            base_lore: "Jarl of Whiterun.".into(),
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
        let smith = domain::NpcProfile {
            id: "0x0001A67C".into(),
            name: "Adrianne Avenicci".into(),
            race: "Imperial".into(),
            gender: "Female".into(),
            current_location: "whiterun".into(),
            factions: vec!["merchants".into()],
            traits: vec!["blacksmith".into(), "artisan".into()],
            base_lore: "Master blacksmith of Warmaiden's.".into(),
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
        let c1 = runtime
            .kg
            .append_commit(
                &head,
                10.0,
                "seed jarl & smith".into(),
                None,
                vec![
                    domain::GraphDelta::UpsertNpc(jarl),
                    domain::GraphDelta::UpsertNpc(smith),
                ],
            )
            .await
            .unwrap();
        runtime.kg.checkout(&c1).await.unwrap();

        let mut cmd_rx = runtime.subscribe_outbound_commands();

        // 1. Jarl attempting supply_or_debt_errand -> RoleMismatch
        let r1 = runtime
            .handle_offer_dynamic_quest(
                "0x0001A677",
                &serde_json::json!({
                    "template_id": "supply_or_debt_errand",
                    "title": "Collect Petty Debt",
                    "objective_summary": "Collect 30 gold from a shopkeeper."
                }),
            )
            .await;
        assert!(matches!(
            r1,
            Err(domain::QuestOfferRejection::RoleMismatch { .. })
        ));

        // 2. Jarl with trust 5.0 < 20.0 attempting diplomatic_envoy -> TrustTooLow
        let r2 = runtime
            .handle_offer_dynamic_quest(
                "0x0001A677",
                &serde_json::json!({
                    "template_id": "diplomatic_envoy",
                    "title": "Diplomatic Writ to Solitude",
                    "objective_summary": "Carry my sealed terms to the western court."
                }),
            )
            .await;
        assert!(matches!(
            r2,
            Err(domain::QuestOfferRejection::TrustTooLow { .. })
        ));

        // 3. Raise Jarl's relationship in KG to 35.0 -> diplomatic_envoy succeeds & pushes BindNativeQuestSlot!
        let c2 = runtime
            .kg
            .append_commit(
                &c1,
                10.5,
                "jarl trusts James".into(),
                None,
                vec![domain::GraphDelta::UpdateRelationship(
                    domain::RelationshipDelta {
                        npc_id: "0x0001A677".into(),
                        delta: 30.0,
                        add_trait: None,
                        reason: "Proved loyalty to Whiterun".into(),
                    },
                )],
            )
            .await
            .unwrap();
        runtime.kg.checkout(&c2).await.unwrap();

        let r3 = runtime
            .handle_offer_dynamic_quest(
                "0x0001A677",
                &serde_json::json!({
                    "template_id": "diplomatic_envoy",
                    "title": "Diplomatic Writ to Solitude",
                    "objective_summary": "Carry my sealed terms to the western court.",
                    "reward_gold": 400
                }),
            )
            .await
            .expect("Jarl with trust 35.0 must materialize diplomatic_envoy");
        assert_eq!(r3.template_id, "diplomatic_envoy");
        assert_eq!(r3.reward_gold, 400);

        let mut saw_jarl_native_bind = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::BindNativeQuestSlot { title, .. } = env.body
                && title == "Diplomatic Writ to Solitude"
            {
                saw_jarl_native_bind = true;
            }
        }
        assert!(
            saw_jarl_native_bind,
            "Jarl diplomatic_envoy must emit BindNativeQuestSlot"
        );

        // 4. Blacksmith with trust 5.0 >= 0.0 offering recover_stolen_item -> succeeds & emits BindNativeQuestSlot!
        let r4 = runtime
            .handle_offer_dynamic_quest(
                "0x0001A67C",
                &serde_json::json!({
                    "template_id": "recover_stolen_item",
                    "title": "Recover Stolen Tempered Blade",
                    "objective_summary": "Bandits stole my finest blade from the rack.",
                    "target_name": "Tempered Steel Blade",
                    "reward_gold": 150
                }),
            )
            .await
            .expect("Blacksmith with trust 5.0 must materialize recover_stolen_item");
        assert_eq!(r4.template_id, "recover_stolen_item");
        assert_eq!(r4.spawned_item_name, "Tempered Steel Blade");

        let mut saw_smith_native_bind = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::BindNativeQuestSlot { title, .. } = env.body
                && title == "Recover Stolen Tempered Blade"
            {
                saw_smith_native_bind = true;
            }
        }
        assert!(
            saw_smith_native_bind,
            "Blacksmith recover_stolen_item must emit BindNativeQuestSlot"
        );

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "quest:m54_4_npc_authored_quests_verified",
                "text": "M54-4 verified: Jarl supply_or_debt_errand -> RoleMismatch, Jarl trust 5 -> TrustTooLow, Jarl trust 35 -> diplomatic_envoy + BindNativeQuestSlot, Blacksmith trust 5 -> recover_stolen_item + BindNativeQuestSlot."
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
    async fn m58_2_seeded_honeypot_rumor_propagation_and_negotiable_antagonist_bite_e2e() {
        // Capture emitted debug callbacks in sequence (and post to MULTITOOL_CALLBACK_URL when set)
        let cb_log = Arc::new(Mutex::new(Vec::<String>::new()));
        struct RecordingCb(Arc<Mutex<Vec<String>>>);
        #[async_trait::async_trait]
        impl domain::DebugCallbackPort for RecordingCb {
            async fn emit(&self, event_name: &str, payload: serde_json::Value) {
                self.0.lock().unwrap().push(event_name.to_string());
                if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
                    && !cb_url.trim().is_empty()
                    && matches!(
                        event_name,
                        "rumor:seeded"
                            | "rumor:propagated"
                            | "rumor:director_bite_triggered"
                            | "quest:deferred_until_letter_read"
                    )
                {
                    let body = serde_json::json!({
                        "uuid": uuid::Uuid::new_v4().to_string(),
                        "type": "notification",
                        "label": event_name,
                        "text": payload.to_string(),
                    });
                    let _ = std::process::Command::new("curl")
                        .args([
                            "-sS",
                            "-X",
                            "POST",
                            "-H",
                            "Content-Type: application/json",
                            "-d",
                            &body.to_string(),
                            cb_url.trim(),
                        ])
                        .output();
                }
            }
        }
        let rec_cb: Arc<dyn domain::DebugCallbackPort> = Arc::new(RecordingCb(cb_log.clone()));
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(rec_cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(rec_cb.clone()),
        );
        let runtime = Arc::new(SidecarRuntime::new(wp, kg, orchestrator, rec_cb));
        let mut cmd_rx = runtime.subscribe_outbound_commands();

        // Day 0 baseline at t=0.0h
        let _ = runtime.run_daily_rumor_cron_if_needed(0.0).await.unwrap();

        // 1. Jarl Balgruuf plants the Necromancer Staff honeypot rumor in Whiterun
        let seeded = runtime
            .handle_seed_rumor(
                "0x0001A677",
                "whiterun",
                &serde_json::json!({
                    "topic": "Necromancer Staff in Whiterun",
                    "summary": "A rogue in Whiterun stumbled onto an ancient Necromancer Staff and is quietly seeking a buyer.",
                    "rumor_kind": "bait",
                    "target_archetype": "necromancer",
                    "rendezvous_location": "riverwood"
                }),
            )
            .await
            .expect("handle_seed_rumor must succeed");
        assert!(seeded.is_bait);
        assert_eq!(seeded.origin_location, "whiterun");
        assert_eq!(seeded.target_archetype.as_deref(), Some("necromancer"));

        // INV-1 check: distant Riverwood NPC (Alvor / 0x00013482) does NOT know yet at t=0
        let alvor_before = runtime
            .kg
            .query_for_npc(&seeded.commit_id, &"0x00013482".to_string(), 0.0)
            .await
            .unwrap();
        assert!(
            !alvor_before.nodes.iter().any(|n| n.id == seeded.rumor_id),
            "INV-1 violation: distant Riverwood NPC must NOT know seeded rumor before road propagation"
        );

        // 2. Day 1 (t=24.0h): 1 hop out of Whiterun -> propagates
        let _ = runtime.run_daily_rumor_cron_if_needed(24.0).await.unwrap();

        // 3. Day 2 (t=48.0h): 2 hops across Skyrim -> triggers negotiable antagonist bite!
        let _ = runtime.run_daily_rumor_cron_if_needed(48.0).await.unwrap();

        // Verify planned callback sequence: rumor:seeded -> rumor:propagated -> rumor:director_bite_triggered -> quest:deferred_until_letter_read
        let events = cb_log.lock().unwrap().clone();
        let idx_seeded = events
            .iter()
            .position(|e| e == "rumor:seeded")
            .expect("rumor:seeded must fire");
        let idx_prop = events
            .iter()
            .position(|e| e == "rumor:propagated")
            .expect("rumor:propagated must fire");
        let idx_bite = events
            .iter()
            .position(|e| e == "rumor:director_bite_triggered")
            .expect("rumor:director_bite_triggered must fire");
        let idx_deferred = events
            .iter()
            .position(|e| e == "quest:deferred_until_letter_read")
            .expect("quest:deferred_until_letter_read must fire");
        assert!(
            idx_seeded < idx_prop && idx_prop < idx_bite && idx_bite < idx_deferred,
            "Expected strict callback order seeded < propagated < director_bite < deferred_quest, got: {:?}",
            events
        );

        // Verify top-left HUD notification, WICourier trap letter, AND ZERO premature BindNativeQuestSlot before BookOpened (M38-3!)
        let mut courier_quest_id: Option<String> = None;
        let mut courier_title: Option<String> = None;
        let mut saw_premature_bind = false;
        let mut saw_rumor_hud_notification = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                GameCommand::ShowNotification { text }
                    if text.contains("Necromancer Staff in Whiterun")
                        && text.contains("Jarl Balgruuf") =>
                {
                    saw_rumor_hud_notification = true;
                }
                GameCommand::SpawnCourierNote {
                    quest_id,
                    title,
                    body,
                    ..
                } => {
                    assert!(
                        body.contains("Necromancer Staff") || title.contains("Necromancer Staff"),
                        "Courier letter must reference the seeded bait topic"
                    );
                    courier_quest_id = Some(quest_id);
                    courier_title = Some(title);
                }
                GameCommand::BindNativeQuestSlot { .. } => {
                    saw_premature_bind = true;
                }
                _ => {}
            }
        }
        assert!(
            saw_rumor_hud_notification,
            "handle_seed_rumor must emit a top-left Skyrim HUD ShowNotification with seeder name and topic"
        );
        let courier_quest_id = courier_quest_id.expect("WICourier trap letter must be dispatched");
        let courier_title = courier_title.expect("WICourier title must be present");
        assert!(
            !saw_premature_bind,
            "M38-3 violation: BindNativeQuestSlot must NEVER fire before BookOpened!"
        );

        // Verify non-hostile negotiable necromancer is queued in PendingScenarioQueue["riverwood"] (#1017)
        let queued = runtime.pending_scenarios.drain_for_location("riverwood");
        assert_eq!(
            queued.len(),
            1,
            "Expected 1 queued antagonist spawn at riverwood"
        );
        match &queued[0].directive {
            consequence_engine::GameDirective::SpawnActors {
                archetype_id,
                hostile_to_player,
                custom_name,
                ..
            } => {
                assert_eq!(archetype_id, "necromancer");
                assert!(
                    !*hostile_to_player,
                    "M58 refinement (#1017): lured antagonist must spawn NON-HOSTILE for live negotiation/double-cross"
                );
                assert!(custom_name.is_some());
            }
            other => panic!("Expected SpawnActors directive, got {:?}", other),
        }

        // Verify living antagonist NPC profile is registered in KG with spread_word capability (#1017)
        let head_now = runtime.ensure_head(48.0).await.unwrap();
        let full_now = runtime.kg.query_full(&head_now).await.unwrap();
        let rumor_node = full_now
            .nodes
            .iter()
            .find(|n| n.id == seeded.rumor_id)
            .expect("Seeded rumor node must exist");
        let antagonist_id = rumor_node
            .metadata
            .get("antagonist_npc_id")
            .and_then(|v| v.as_str())
            .expect("antagonist_npc_id must be recorded on rumor node");
        let antagonist_npc = runtime
            .kg
            .get_npc(&head_now, &antagonist_id.to_string())
            .await
            .unwrap()
            .expect("Living antagonist NPC profile must be registered in KG");
        assert!(
            antagonist_npc
                .capabilities
                .contains(&domain::TOOL_SPREAD_WORD.to_string()),
            "Lured antagonist must have spread_word capability for counter-rumors on double-cross"
        );

        // Verify idempotency: re-evaluating bites fires ZERO duplicate bites
        let second_pass = runtime
            .evaluate_seeded_rumor_bites(&head_now, 72.0)
            .await
            .unwrap();
        assert!(
            second_pass.is_empty(),
            "evaluate_seeded_rumor_bites must be strictly idempotent"
        );

        // Verify BookOpened on the courier letter now binds the native quest slot (M38-3)
        let book_cmds = runtime
            .process_game_event(GameEvent::BookOpened {
                form_id: "0x000AA001".into(),
                title: courier_title,
                is_custom_courier_note: true,
                game_time_hours: 49.0,
            })
            .await
            .unwrap();
        let mut saw_bound_on_read = book_cmds.iter().any(|cmd| {
            matches!(
                cmd,
                GameCommand::BindNativeQuestSlot { quest_id, title, .. }
                if quest_id == &courier_quest_id || title.contains("Necromancer Staff")
            )
        });
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::BindNativeQuestSlot {
                quest_id, title, ..
            } = env.body
                && (quest_id == courier_quest_id || title.contains("Necromancer Staff"))
            {
                saw_bound_on_read = true;
            }
        }
        assert!(
            saw_bound_on_read,
            "Reading the WICourier trap letter (BookOpened) must bind the deferred native quest slot!"
        );
    }

    #[tokio::test]
    async fn m59_2_durable_sqlite_pipeline_checkpoint_and_restart_resume_e2e() {
        use domain::ActionPipelineStorePort;
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(crate::EnvHttpDebugCallback::from_env());
        let rt = SidecarRuntime::new(wp.clone(), kg.clone(), orch, debug_cb)
            .with_pipeline_store(kg.clone());
        let head = rt.ensure_head(0.0).await.unwrap();

        // Seed live perception with a loose Wooden Bucket ground item in Dragonsreach
        rt.orchestrator
            .live_perception()
            .upsert_observation(domain::NpcLiveAwareness {
                npc_id: "0x0001A681".into(),
                npc_name: "Gerda".into(),
                base_form_id: Some("0x00013BC2".into()),
                voice_type: None,
                location_id: "whiterun".into(),
                is_interior: true,
                distance_to_player_meters: 3.0,
                world_pos_meters: None,
                can_see_player: true,
                can_hear_player: true,
                detection_level: 50,
                player_weapon_drawn: false,
                player_is_sneaking: false,
                player_in_combat: false,
                npc_in_combat: false,
                npc_weapon_drawn: false,
                npc_health_pct: 100.0,
                npc_activity: None,
                nearby_living_npcs: vec![],
                nearby_dead_npcs: vec![],
                seen_entities: vec![],
                heard_signals: vec![],
                nearby_items: vec![domain::NearbyGroundItem {
                    ref_id: "0xFF009911".into(),
                    name: "Wooden Bucket".into(),
                    item_kind: "misc".into(),
                    distance_meters: 4.2,
                }],
                updated_game_time: 10.0,
                updated_wall_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64,
            });

        // 1. Full multi-step Gerda pipeline: ApproachActor -> ScanNearbyItems -> BranchCondition -> ApproachObject -> PickupItem
        let plan = domain::parse_action_graph_plan(
            "0x0001A681",
            &serde_json::json!({
                "goal": "Check hall for trash and clean up any bucket found",
                "steps": [
                    { "id": "walk_balgruuf", "kind": "approach_actor", "target": "Jarl Balgruuf the Greater", "on_ok": "scan_trash" },
                    { "id": "scan_trash", "kind": "scan_nearby_items", "query": "bucket", "radius_m": 15.0, "on_ok": "check_found" },
                    {
                        "id": "check_found",
                        "kind": "branch_condition",
                        "expr": { "op": "var_exists", "key": "found_item_ref_id" },
                        "on_true": "walk_bucket",
                        "on_false": "all_clean"
                    },
                    { "id": "walk_bucket", "kind": "approach_object", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name", "on_ok": "pick_bucket" },
                    { "id": "pick_bucket", "kind": "pickup_item", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" },
                    { "id": "all_clean", "kind": "speak_ambient", "line": "Hall is spotless." }
                ]
            }),
            0,
        )
        .expect("valid Gerda plan");

        let rec = rt
            .execute_action_pipeline(plan.clone(), "whiterun")
            .await
            .expect("pipeline executes");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec.executed_nodes.len(), 5);
        assert_eq!(
            rec.bound_variables
                .get("$found_item_ref_id")
                .map(String::as_str),
            Some("0xFF009911")
        );

        // Verify persisted in SQLite action_pipelines
        let persisted = rt.list_persisted_action_pipelines(10);
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].status_kind, "completed");

        // 2. Simulate a mid-pipeline crash/restart at `walk_bucket` with persisted blackboard
        let mut mid_vars = std::collections::HashMap::new();
        mid_vars.insert("$found_item_ref_id".into(), "0xFF009911".into());
        mid_vars.insert("$found_item_name".into(), "Wooden Bucket".into());
        let mut resumed_plan = plan.clone();
        resumed_plan.plan_id = "plan_resume_test_01".into();
        let mid_record = domain::ActionPlanExecutionRecord {
            plan_id: resumed_plan.plan_id.clone(),
            root_plan_id: resumed_plan.root_plan_id.clone(),
            actor_id: resumed_plan.actor_id.clone(),
            trigger_summary: resumed_plan.trigger_summary.clone(),
            cascade_depth: 0,
            next_responsible: resumed_plan.next_responsible.clone(),
            metadata: resumed_plan.metadata.clone(),
            status: domain::ActionPlanStatus::Running,
            active_node_id: Some("walk_bucket".into()),
            executed_nodes: vec![
                domain::ExecutedNodeTrace {
                    node_id: "walk_balgruuf".into(),
                    action_kind: "approach_actor".into(),
                    ok: true,
                    outcome: None,
                    detail: "pre-crash".into(),
                },
                domain::ExecutedNodeTrace {
                    node_id: "scan_trash".into(),
                    action_kind: "scan_nearby_items".into(),
                    ok: true,
                    outcome: None,
                    detail: "pre-crash".into(),
                },
                domain::ExecutedNodeTrace {
                    node_id: "check_found".into(),
                    action_kind: "branch_condition".into(),
                    ok: true,
                    outcome: None,
                    detail: "pre-crash".into(),
                },
            ],
            bound_variables: mid_vars,
            last_outcome: None,
            started_at_ms: 1000,
            finished_at_ms: None,
        };
        kg.save_action_pipeline(&resumed_plan, &mid_record, "whiterun", &head)
            .expect("seed mid-crash pipeline");

        let resumed_count = rt.resume_pending_pipelines().await;
        assert_eq!(resumed_count, 1);

        let after_resume = kg
            .load_action_pipeline("plan_resume_test_01")
            .unwrap()
            .expect("resumed row");
        assert_eq!(after_resume.status_kind, "completed");
        // Must have executed ONLY the remaining 2 nodes (3 pre-crash + 2 resumed = 5 total; no repeats!)
        assert_eq!(after_resume.record.executed_nodes.len(), 5);
        assert_eq!(after_resume.record.executed_nodes[3].node_id, "walk_bucket");
        assert_eq!(after_resume.record.executed_nodes[4].node_id, "pick_bucket");
    }

    #[tokio::test]
    async fn m60_3_bidirectional_watch_callbacks_and_anti_pingpong() {
        let rt = build_runtime();
        let _ = rt
            .process_game_event(GameEvent::SessionNewGame {
                game_id: "skyrim".into(),
                world_pack: "skyrim".into(),
            })
            .await
            .unwrap();
        rt.connected_clients.fetch_add(1, Ordering::SeqCst);
        let mut cmd_rx = rt.subscribe_outbound_commands();

        // 1. Live approach interrupted immediately by native SKSE WatchedActorCallback(PlayerActivated)
        let plan = domain::parse_action_graph_plan(
            "0x0001A677",
            &serde_json::json!({
                "goal": "Walk to player",
                "steps": [
                    { "kind": "approach_actor", "target": "player", "pace": "walk" }
                ]
            }),
            0,
        )
        .expect("valid approach plan");
        let plan_id = plan.plan_id.clone();

        let rt_exec = rt.clone();
        let exec_task = tokio::spawn(async move {
            rt_exec.execute_action_pipeline(plan, "whiterun").await
        });

        // Wait until WatchActors(Approaching) + ApproachActor are dispatched
        let mut saw_watch_acting = false;
        let mut saw_watch_approaching = false;
        let mut saw_approach = false;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !(saw_watch_approaching && saw_approach) {
                if let Ok(env) = cmd_rx.recv().await {
                    match env.body {
                        GameCommand::WatchActors { phase, .. } => {
                            if phase == domain::WatchPhase::Acting {
                                saw_watch_acting = true;
                            } else if phase == domain::WatchPhase::Approaching {
                                saw_watch_approaching = true;
                            }
                        }
                        GameCommand::ApproachActor { .. } => saw_approach = true,
                        _ => {}
                    }
                }
            }
        })
        .await
        .expect("WatchActors + ApproachActor dispatched");
        assert!(saw_watch_acting, "must emit WatchActors(Acting)");
        assert!(saw_watch_approaching, "must emit WatchActors(Approaching)");

        // Push native SKSE WatchedActorCallback(PlayerActivated) -> must interrupt immediately!
        rt.process_game_event(GameEvent::WatchedActorCallback {
            plan_id: plan_id.clone(),
            actor_id: "0x0001A677".into(),
            event_kind: domain::WatchedActorEventKind::PlayerActivated,
            detail: "Player activated watched NPC".into(),
            distance_m: Some(1.6),
            data: serde_json::json!({ "role": "primary" }),
            game_time_hours: 12.0,
        })
        .await
        .unwrap();

        let rec = tokio::time::timeout(std::time::Duration::from_secs(3), exec_task)
            .await
            .expect("must interrupt promptly without timeout")
            .unwrap()
            .unwrap();
        assert_eq!(
            rec.status,
            domain::ActionPlanStatus::Aborted {
                reason: domain::InterruptReason::PlayerPreempted
            }
        );

        // Verify WatchActors(Clear) was emitted on abort
        let mut saw_clear = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::WatchActors {
                phase: domain::WatchPhase::Clear,
                ..
            } = env.body
            {
                saw_clear = true;
            }
        }
        assert!(saw_clear, "must emit WatchActors(Clear) when pipeline finishes/aborts");

        // 2. Anti-ping-pong blocks A -> B -> A handoff cleanly
        let mut bounce_plan = domain::parse_action_graph_plan(
            "0x000C247E",
            &serde_json::json!({
                "goal": "Speak ambient and bounce back to guard",
                "steps": [
                    { "kind": "speak_ambient", "line": "All clean." }
                ],
                "next_responsible": { "entity_type": "npc", "entity_id": "0x00037057" }
            }),
            2,
        )
        .expect("valid bounce plan");
        bounce_plan.prior_graph_history = vec![domain::PriorGraphSegment {
            plan_id: "prev_guard_plan".into(),
            actor_id: "0x00037057".into(),
            actor_name: "Whiterun Guard".into(),
            trigger_summary: "Tell Gerda".into(),
            executed_steps: vec!["talk_to_npc(ok)".into()],
            spoken_summary: None,
        }];
        let bounce_rec = rt
            .execute_action_pipeline(bounce_plan, "whiterun")
            .await
            .unwrap();
        assert_eq!(bounce_rec.status, domain::ActionPlanStatus::Completed);
    }

    #[tokio::test]
    async fn m65_2_farengar_craft_transfer_bind_and_remote_call() {
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let rt = Arc::new(
            SidecarRuntime::new(
                wp,
                kg.clone(),
                orchestrator,
                Arc::new(domain::NoopDebugCallback),
            )
            .with_pipeline_store(kg.clone())
            .with_artifact_store(kg.clone()),
        );
        let mut cmd_rx = rt.outbound_cmd_tx.subscribe();

        // 1. Farengar executes CraftCustomItem -> TransferItem(player)
        let plan = domain::ActionGraphPlan {
            plan_id: "plan_m65_farengar".into(),
            actor_id: "0x0001A682".into(),
            trigger_summary: "Craft Communication Staff and hand it to player".into(),
            entry_node_id: "craft".into(),
            nodes: vec![
                domain::ActionNode {
                    id: "craft".into(),
                    action: domain::ActionKind::CraftCustomItem {
                        template_id: "staff_arcane_link".into(),
                        display_name: "Посох Зова Балгруфа".into(),
                        lore_description: "Создан Фаренгаром для связи с Ярлом.".into(),
                        triggers: vec![
                            domain::ArtifactTriggerKind::OnCastMarkTarget,
                            domain::ArtifactTriggerKind::OnHoldCastMic,
                        ],
                        effects: vec![domain::ArtifactEffectKind::RemoteNpcLink {
                            target_actor_id: None,
                            audio_style: "ethereal".into(),
                            charges: Some(10),
                        }],
                        target_actor_id: None,
                    },
                    on_ok: Some("give".into()),
                    on_fail: None,
                    outcome_branches: std::collections::HashMap::new(),
                },
                domain::ActionNode {
                    id: "give".into(),
                    action: domain::ActionKind::TransferItem {
                        target: "player".into(),
                        item_name: "Посох Зова Балгруфа".into(),
                        count: 1,
                        direction: domain::TransferDirection::Give,
                    },
                    on_ok: None,
                    on_fail: None,
                    outcome_branches: std::collections::HashMap::new(),
                },
            ],
            chain_complete: true,
            prior_graph_history: Vec::new(),
            next_responsible: None,
            cascade_depth: 0,
            root_plan_id: Some("plan_m65_farengar".into()),
            metadata: serde_json::Value::Null,
            obligation_status: None,
            obligation_reason: None,
        };
        let rec = rt
            .execute_action_pipeline(plan, "whiterun")
            .await
            .expect("Farengar craft+transfer pipeline must succeed");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);

        // Verify SpawnCustomItem (non-hostile, no_random_enchantment=true) + TransferItem (play_handover_anim=true)
        let mut saw_spawn_staff = false;
        let mut saw_transfer_anim = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                GameCommand::SpawnCustomItem {
                    custom_name,
                    no_random_enchantment,
                    supports_mark_target,
                    supports_hold_mic,
                    target_actor_id,
                    ..
                } if custom_name == "Посох Зова Балгруфа" => {
                    assert!(no_random_enchantment, "staff must skip random combat enchantments");
                    assert!(supports_mark_target);
                    assert!(supports_hold_mic);
                    assert_eq!(target_actor_id.as_deref(), Some("0x0001A682"));
                    saw_spawn_staff = true;
                }
                GameCommand::TransferItem {
                    target_actor_id,
                    item_name,
                    play_handover_anim,
                    artifact_id,
                    ..
                } if item_name == "Посох Зова Балгруфа" => {
                    assert_eq!(target_actor_id, "player");
                    assert!(play_handover_anim);
                    assert!(artifact_id.is_some());
                    saw_transfer_anim = true;
                }
                _ => {}
            }
        }
        assert!(saw_spawn_staff, "must emit non-hostile SpawnCustomItem");
        assert!(saw_transfer_anim, "must emit TransferItem with handover anim");

        // 2. Artifact is now owned by player in SQLite AND written back into rec.metadata.crafted_artifacts (M66-2)!
        let arts = rt.list_artifacts(10);
        assert_eq!(arts.len(), 1);
        let art_id = arts[0].artifact_id.clone();
        assert_eq!(arts[0].owner_actor_id, "player");
        assert!(arts[0].linked_actor_id.is_none());
        assert_eq!(
            rec.metadata["crafted_artifacts"][0]["artifact_id"],
            art_id.as_str()
        );
        assert_eq!(
            rec.metadata["crafted_artifacts"][0]["owner_actor_id"],
            "player"
        );

        // 3. Player taps staff on Jarl Balgruuf -> ArtifactBoundTarget binds 0x0001A677
        rt.process_game_event(GameEvent::ArtifactBoundTarget {
            artifact_id: art_id.clone(),
            target_actor_id: "0x0001A677".into(),
            target_actor_name: "Jarl Balgruuf the Greater".into(),
        })
        .await
        .expect("bind target");
        let bound = rt.get_artifact(&art_id).expect("artifact exists");
        assert_eq!(bound.linked_actor_id.as_deref(), Some("0x0001A677"));

        // 4. Player holds cast button from afar -> remote voice call routed to Balgruuf
        let res = rt
            .handle_remote_artifact_utterance(
                &art_id,
                "Ярл Балгруф, слышишь меня через посох Фаренгара?",
                domain::InputMode::Speech,
            )
            .await
            .expect("remote call must route to Balgruuf");
        assert_eq!(res["ok"], true);
        assert_eq!(res["route"], "artifact_remote_link");
        assert_eq!(res["npc_id"], "0x0001A677");
        assert!(!res["reply_text"].as_str().unwrap_or("").is_empty());
        assert_eq!(
            rt.get_artifact(&art_id).unwrap().charges_remaining,
            Some(9)
        );
    }

    #[tokio::test]
    async fn m67_1_open_npc_inventory_and_live_inventory_sync() {
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let rt = Arc::new(
            SidecarRuntime::new(
                wp,
                kg.clone(),
                orchestrator.clone(),
                Arc::new(domain::NoopDebugCallback),
            )
            .with_pipeline_store(kg.clone())
            .with_artifact_store(kg),
        );
        let mut cmd_rx = rt.outbound_cmd_tx.subscribe();

        // 1. Execute OpenNpcInventory via ActionGraph
        let plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Open inventory to accept 3 crafting components",
                "next_responsible": null,
                "steps": [
                    { "id": "s1", "kind": "open_npc_inventory", "mode": "gift" }
                ]
            }),
            0,
        )
        .expect("open_npc_inventory parses");
        let rec = rt
            .execute_action_pipeline(plan, "whiterun")
            .await
            .expect("pipeline executes");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);

        let mut saw_open = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::OpenNpcInventory { npc_id, mode, .. } = env.body {
                assert_eq!(npc_id, "0x00013BBB");
                assert_eq!(mode, "gift");
                saw_open = true;
            }
        }
        assert!(saw_open, "must emit GameCommand::OpenNpcInventory");

        // 2. Game adapter sends NpcInventoryUpdated after player places 3 items in GiftMenu
        rt.process_game_event(GameEvent::NpcInventoryUpdated {
            npc_id: "0x00013BBB".into(),
            npc_name: "Farengar Secret-Fire".into(),
            items: vec![
                domain::NpcInventoryItem {
                    form_id: "0x00034CDD".into(),
                    name: "Bone Meal".into(),
                    count: 1,
                },
                domain::NpcInventoryItem {
                    form_id: "0x00064B3F".into(),
                    name: "Cabbage".into(),
                    count: 1,
                },
                domain::NpcInventoryItem {
                    form_id: "0x00063B44".into(),
                    name: "Sapphire".into(),
                    count: 1,
                },
            ],
        })
        .await
        .expect("NpcInventoryUpdated processed");

        let inv = orchestrator
            .live_perception()
            .get_npc_inventory("0x00013BBB");
        assert_eq!(inv.len(), 3);
        let summary = orchestrator
            .live_perception()
            .format_npc_inventory_summary("0x00013BBB")
            .expect("formatted summary");
        assert!(summary.contains("Bone Meal"));
        assert!(summary.contains("Sapphire"));
    }

    #[tokio::test]
    async fn m69_1_action_graph_only_open_inventory_and_transfer_target_resolution() {
        use domain::WorldActionMCPPort;
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let head = kg.init_from_world_pack(&wp, 15.0).await.unwrap();
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let farengar = kg
            .get_npc(&head, &"0x00013BBB".into())
            .await
            .unwrap()
            .expect("Farengar in world_pack");

        let dummy_scene = domain::SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 15.0,
            nearby_npcs: vec![],
            nearby_items: vec![],
            npc_activity: None,
            player_activity: None,
        };
        // 1. Standalone dialogue tools must NOT expose `open_npc_inventory` (M69-1)
        let standalone_tools = mcp.eligible_tools(&farengar, &dummy_scene);
        assert!(
            !standalone_tools
                .iter()
                .any(|t| t.name == domain::TOOL_OPEN_NPC_INVENTORY),
            "open_npc_inventory must NEVER be exposed as an out-of-band standalone dialogue tool"
        );
        let rejected = mcp
            .validate_and_translate(
                &farengar,
                &dummy_scene,
                &domain::ToolCall {
                    id: "tc_bad_inv".into(),
                    name: domain::TOOL_OPEN_NPC_INVENTORY.into(),
                    arguments: serde_json::json!({ "mode": "gift" }),
                },
            )
            .await;
        assert!(
            rejected.is_err(),
            "out-of-band open_npc_inventory must be rejected outside execute_action_pipeline"
        );

        // 2. TransferItem in ActionGraph must resolve target NPC (Balgruuf 0x0001A677), NEVER self (Farengar)
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let obs_list: Vec<domain::NpcLiveAwareness> = serde_json::from_value(serde_json::json!([
            {
                "npc_id": "0x0001A677",
                "base_form_id": "0x00013BBD",
                "npc_name": "Balgruuf the Greater",
                "location_id": "whiterun",
                "is_interior": true,
                "can_see_player": true,
                "can_hear_player": true,
                "detection_level": 100,
                "distance_to_player_meters": 2.0,
                "player_is_sneaking": false,
                "player_weapon_drawn": false,
                "player_in_combat": false,
                "npc_in_combat": false,
                "npc_weapon_drawn": false,
                "npc_health_pct": 1.0,
                "updated_game_time": 15.0
            },
            {
                "npc_id": "0x00013BBB",
                "base_form_id": "0x00013BBB",
                "npc_name": "Farengar Secret-Fire",
                "location_id": "whiterun",
                "is_interior": true,
                "can_see_player": true,
                "can_hear_player": true,
                "detection_level": 100,
                "distance_to_player_meters": 4.0,
                "player_is_sneaking": false,
                "player_weapon_drawn": false,
                "player_in_combat": false,
                "npc_in_combat": false,
                "npc_weapon_drawn": false,
                "npc_health_pct": 1.0,
                "updated_game_time": 15.0
            }
        ]))
        .expect("NpcLiveAwareness json");
        orchestrator.live_perception().upsert_snapshot(obs_list);

        let rt = Arc::new(
            SidecarRuntime::new(
                wp,
                kg.clone(),
                orchestrator,
                Arc::new(domain::NoopDebugCallback),
            )
            .with_pipeline_store(kg.clone())
            .with_artifact_store(kg),
        );
        let mut cmd_rx = rt.outbound_cmd_tx.subscribe();

        let plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Hand staff to Jarl Balgruuf",
                "next_responsible": null,
                "steps": [
                    {
                        "id": "s1",
                        "kind": "transfer_item",
                        "target": "0x0001A677",
                        "item_name": "Arcane Link Staff",
                        "count": 1,
                        "direction": "give"
                    }
                ]
            }),
            0,
        )
        .expect("transfer_item plan parses");
        let rec = rt
            .execute_action_pipeline(plan, "whiterun")
            .await
            .expect("pipeline executes");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);

        let mut saw_transfer = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::TransferItem {
                npc_id,
                target_actor_id,
                item_name,
                ..
            } = env.body
            {
                assert_eq!(npc_id, "0x00013BBB");
                assert_eq!(
                    target_actor_id, "0x0001A677",
                    "TransferItem must resolve target=0x0001A677 (Balgruuf), NEVER self 0x00013BBB"
                );
                assert_eq!(item_name, "Arcane Link Staff");
                saw_transfer = true;
            }
        }
        assert!(saw_transfer, "must emit GameCommand::TransferItem");
    }

    #[tokio::test]
    async fn m70_1_inspect_my_inventory_and_late_pickup_awareness() {
        use domain::WorldActionMCPPort;
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let head = kg.init_from_world_pack(&wp, 15.0).await.unwrap();
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let farengar = kg
            .get_npc(&head, &"0x00013BBB".into())
            .await
            .unwrap()
            .expect("Farengar in world_pack");
        let dummy_scene = domain::SceneContext {
            location_id: "whiterun".into(),
            weather: None,
            game_time_hours: 15.0,
            nearby_npcs: vec![],
            nearby_items: vec![],
            npc_activity: None,
            player_activity: None,
        };
        assert!(
            mcp.eligible_tools(&farengar, &dummy_scene)
                .iter()
                .any(|t| t.name == domain::TOOL_INSPECT_MY_INVENTORY),
            "inspect_my_inventory must be exposed as read-only MCP tool"
        );

        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let rt = Arc::new(
            SidecarRuntime::new(
                wp,
                kg.clone(),
                orchestrator.clone(),
                Arc::new(domain::NoopDebugCallback),
            )
            .with_pipeline_store(kg.clone())
            .with_artifact_store(kg),
        );

        // 1. Craft custom staff -> immediately synced into Farengar's live inventory cache
        let craft_plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Craft communication staff",
                "next_responsible": null,
                "steps": [
                    {
                        "id": "s1",
                        "kind": "craft_custom_item",
                        "template_id": "staff_arcane_link",
                        "display_name": "Посох связи",
                        "lore_description": "Посох для связи с ярлом.",
                        "triggers": ["on_cast_mark_target", "on_hold_cast_mic"],
                        "effects": [{ "kind": "remote_npc_link", "target_actor_id": "0x0001A677" }]
                    }
                ]
            }),
            0,
        )
        .expect("craft plan parses");
        let rec = rt
            .execute_action_pipeline(craft_plan, "whiterun")
            .await
            .expect("craft executes");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        let inv_after_craft = orchestrator
            .live_perception()
            .get_npc_inventory("0x00013BBB");
        assert!(
            inv_after_craft.iter().any(|i| i.name == "Посох связи"),
            "crafted staff must appear in Farengar's inventory for late pickup"
        );

        // 2. Player returns later -> transfer_item to player removes it from Farengar's cache
        let xfer_plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Deliver ready staff to returning player",
                "next_responsible": null,
                "steps": [
                    {
                        "id": "s1",
                        "kind": "transfer_item",
                        "target": "player",
                        "item_name": "Посох связи",
                        "count": 1,
                        "direction": "give"
                    }
                ]
            }),
            0,
        )
        .expect("xfer plan parses");
        let rec2 = rt
            .execute_action_pipeline(xfer_plan, "whiterun")
            .await
            .expect("xfer executes");
        assert_eq!(rec2.status, domain::ActionPlanStatus::Completed);
        let inv_after_xfer = orchestrator
            .live_perception()
            .get_npc_inventory("0x00013BBB");
        assert!(
            !inv_after_xfer.iter().any(|i| i.name == "Посох связи"),
            "transferred staff must be removed from Farengar's inventory cache"
        );
    }

    #[tokio::test]
    async fn m70_2_ui_menu_callbacks_and_close_menu() {
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let rt = Arc::new(SidecarRuntime::new(
            wp,
            kg,
            orchestrator,
            Arc::new(domain::NoopDebugCallback),
        ));
        assert!(rt.open_ui_menus().is_empty());

        rt.process_game_event(GameEvent::UiMenuStateChanged {
            menu_name: "TweenMenu".into(),
            is_open: true,
        })
        .await
        .unwrap();
        rt.process_game_event(GameEvent::UiMenuStateChanged {
            menu_name: "GiftMenu".into(),
            is_open: true,
        })
        .await
        .unwrap();
        assert_eq!(rt.open_ui_menus(), vec!["GiftMenu", "TweenMenu"]);

        rt.process_game_event(GameEvent::UiMenuStateChanged {
            menu_name: "GiftMenu".into(),
            is_open: false,
        })
        .await
        .unwrap();
        assert_eq!(rt.open_ui_menus(), vec!["TweenMenu"]);
    }

    #[tokio::test]
    async fn m70_3_reachability_rules_interior_vs_exterior_30m() {
        let lp = domain::LivePerceptionStore::default();
        // Absent from live perception -> unreachable (different cell / unloaded)
        let (r0, _, reason0) = lp.is_player_physically_reachable("0x00013BBB");
        assert!(!r0);
        assert_eq!(reason0, "different_cell_or_unloaded");

        // Interior cell -> reachable regardless of hall distance
        let obs_int: Vec<domain::NpcLiveAwareness> = serde_json::from_value(serde_json::json!([
            {
                "npc_id": "0x00013BBB",
                "npc_name": "Farengar Secret-Fire",
                "location_id": "whiterun",
                "is_interior": true,
                "can_see_player": false,
                "can_hear_player": false,
                "detection_level": 0,
                "distance_to_player_meters": 42.0,
                "player_is_sneaking": false,
                "player_weapon_drawn": false,
                "player_in_combat": false,
                "npc_in_combat": false,
                "npc_weapon_drawn": false,
                "npc_health_pct": 1.0,
                "updated_game_time": 15.0
            }
        ]))
        .unwrap();
        lp.upsert_snapshot(obs_int);
        let (r1, _, reason1) = lp.is_player_physically_reachable("0x00013BBB");
        assert!(r1);
        assert_eq!(reason1, "same_interior_cell");

        // Exterior > 30m -> unreachable; <= 30m -> reachable
        let obs_ext: Vec<domain::NpcLiveAwareness> = serde_json::from_value(serde_json::json!([
            {
                "npc_id": "0x00013BB9",
                "npc_name": "Adrianne Avenicci",
                "location_id": "whiterun",
                "is_interior": false,
                "can_see_player": false,
                "can_hear_player": false,
                "detection_level": 0,
                "distance_to_player_meters": 38.0,
                "player_is_sneaking": false,
                "player_weapon_drawn": false,
                "player_in_combat": false,
                "npc_in_combat": false,
                "npc_weapon_drawn": false,
                "npc_health_pct": 1.0,
                "updated_game_time": 15.0
            }
        ]))
        .unwrap();
        lp.upsert_snapshot(obs_ext);
        let (r2, _, reason2) = lp.is_player_physically_reachable("0x00013BB9");
        assert!(!r2);
        assert_eq!(reason2, "exterior_out_of_range_30m");
    }

    #[tokio::test]
    async fn m72_1_recruit_and_dismiss_any_npc_companion() {
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let rt = Arc::new(
            SidecarRuntime::new(
                wp,
                kg.clone(),
                orchestrator.clone(),
                Arc::new(EnvHttpDebugCallback::from_env()),
            )
            .with_pipeline_store(kg.clone())
            .with_artifact_store(kg),
        );
        let mut cmd_rx = rt.outbound_cmd_tx.subscribe();
        assert!(rt.active_companions().is_empty());

        // 1. Recruit Farengar (non-vanilla follower) as a combat ally via ActionGraph
        let recruit_plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Join the traveler as an arcane companion",
                "next_responsible": null,
                "steps": [
                    { "id": "s1", "kind": "recruit_companion", "combat_ally": true }
                ]
            }),
            0,
        )
        .expect("recruit_companion parses");
        let rec = rt
            .execute_action_pipeline(recruit_plan, "whiterun")
            .await
            .expect("recruit pipeline executes");
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rt.active_companions(), vec!["0x00013BBB".to_string()]);

        let mut saw_recruit = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::SetFollowPlayer {
                actor_id,
                enable,
                combat_ally,
                activate_to_follow,
                ..
            } = env.body
            {
                assert_eq!(actor_id, "0x00013BBB");
                assert!(enable);
                assert!(combat_ally);
                assert!(!activate_to_follow);
                saw_recruit = true;
            }
        }
        assert!(saw_recruit, "must dispatch SetFollowPlayer(enable=true, combat_ally=true)");

        // 2. Dismiss Farengar cleanly back to his home schedule
        let dismiss_plan = domain::parse_action_graph_plan(
            "0x00013BBB",
            &serde_json::json!({
                "goal": "Part ways and return to Dragonsreach",
                "next_responsible": null,
                "steps": [
                    { "id": "s1", "kind": "dismiss_companion" }
                ]
            }),
            0,
        )
        .expect("dismiss_companion parses");
        let rec2 = rt
            .execute_action_pipeline(dismiss_plan, "whiterun")
            .await
            .expect("dismiss pipeline executes");
        assert_eq!(rec2.status, domain::ActionPlanStatus::Completed);
        assert!(rt.active_companions().is_empty());

        let mut saw_dismiss = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::SetFollowPlayer {
                actor_id,
                enable,
                combat_ally,
                ..
            } = env.body
            {
                assert_eq!(actor_id, "0x00013BBB");
                assert!(!enable);
                assert!(!combat_ally);
                saw_dismiss = true;
            }
        }
        assert!(saw_dismiss, "must dispatch SetFollowPlayer(enable=false)");
    }

    #[tokio::test]
    async fn resolve_verification_target_finds_jarl_beyond_economy_circle_and_excludes_hrongar() {
        let wp = Arc::new(load_world_pack());
        // Regression: Hrongar must NOT be tagged as "jarl" in world_pack.json
        let hrongar = wp
            .npcs
            .iter()
            .find(|n| n.id.eq_ignore_ascii_case("0x00013BBC"))
            .expect("Hrongar must exist in world_pack");
        assert!(
            !hrongar.traits.iter().any(|t| t.eq_ignore_ascii_case("jarl")),
            "Hrongar is NOT the Jarl of Whiterun and must not carry the 'jarl' trait"
        );

        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orchestrator = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::DailyHopPropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let runtime = Arc::new(SidecarRuntime::new(
            wp,
            kg,
            orchestrator,
            Arc::new(domain::NoopDebugCallback),
        ));

        // Seed 6 closer NPCs (pushing Balgruuf at 20.4m OUTSIDE the top-5 select_economy_circle!)
        let mut obs = vec![
            ("0x0001A67E", "Farengar Secret-Fire", Some("0x00013BBB"), 2.0f32),
            ("0x0001A67A", "Dagny", None, 4.0f32),
            ("0x00037057", "Whiterun Guard", None, 6.0f32),
            ("0x00037058", "Whiterun Guard", None, 8.0f32),
            ("0x0001A67C", "Fianna", None, 10.0f32),
            ("0x0001A67D", "Proventus Avenicci", None, 12.0f32),
            ("0x0001A677", "Balgruuf the Greater", Some("0x00013BBD"), 20.4f32),
        ];
        for (id, name, base, dist) in obs.drain(..) {
            runtime
                .orchestrator
                .live_perception()
                .upsert_observation(domain::NpcLiveAwareness {
                    npc_id: id.into(),
                    npc_name: name.into(),
                    base_form_id: base.map(|s| s.into()),
                    voice_type: None,
                    location_id: "whiterun".into(),
                    is_interior: true,
                    distance_to_player_meters: dist,
                world_pos_meters: None,
                    can_see_player: true,
                    can_hear_player: true,
                    detection_level: 50,
                    player_weapon_drawn: false,
                    player_is_sneaking: false,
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
                    updated_wall_ms: 0,
                });
        }

        // Balgruuf is #7 closest (outside top-5 economy circle), yet "Ярл", "Jarl", and BaseFormID
        // 0x00013BBD must ALL resolve to Balgruuf's live RefID 0x0001A677!
        for query in ["Ярл", "Jarl", "Balgruuf", "0x00013BBD"] {
            let resolved = runtime
                .resolve_verification_target_npc(query, "0x0001A67E")
                .await
                .unwrap_or_else(|| panic!("query '{query}' must resolve to Balgruuf"));
            assert_eq!(
                resolved.0, "0x0001A677",
                "query '{query}' resolved to wrong NPC: {:?}",
                resolved
            );
        }
    }
}

/// Normalizes a courier letter title by stripping chronological part suffixes
/// (`ч.1`, `ч.2`, `P.1`, `P.2`, etc.) so follow-up letters map to the same native quest arc.
fn normalize_courier_arc_title(raw: &str) -> (String, String) {
    let mut s = raw.trim().to_string();
    for sep in [" — ", " - ", " (", " "] {
        if let Some(idx) = s.rfind(sep) {
            let tail = s[idx + sep.len()..]
                .trim()
                .trim_end_matches(')')
                .to_lowercase();
            let is_part = (tail.starts_with("p.") && tail[2..].chars().all(|c| c.is_ascii_digit()) && tail.len() > 2)
                || (tail.starts_with("ч.") && tail["ч.".len()..].chars().all(|c| c.is_ascii_digit()) && tail.len() > "ч.".len());
            if is_part {
                s = s[..idx].trim().to_string();
                break;
            }
        }
    }
    if s.is_empty() {
        s = raw.trim().to_string();
    }
    let key = s.to_lowercase();
    (s, key)
}

/// Localizes `world-sim` HUD headlines into natural Russian when `SKYRIM_AI_LANGUAGE=ru`
/// so zero English template phrases leak into the Skyrim HUD (`journal#978`).
fn localize_world_sim_hud_ru(out: &world_sim::WorldSimOutput, loc: &str) -> String {
    let a = out.primary_npc_name.as_deref().unwrap_or("местный житель");
    let b = out.secondary_npc_name.as_deref().unwrap_or("местный житель");
    match out.event.event_kind.as_str() {
        "npc_quarrel" => format!("{a} и {b} крупно поссорились ({loc})"),
        "npc_alliance" => format!("{a} и {b} заключили союз ({loc})"),
        "robbery" => format!("{a} стал жертвой ограбления ({loc}); {b} видел беглеца"),
        "treasury_heist" => format!("Воры обчистили сундук {a} ({loc})"),
        "mysterious_murder" => format!("Слух об убийстве ({loc}): {a} подозревает {b}"),
        "dark_resurrection" => format!("{a} сообщает о тёмном ритуале воскрешения близ {loc}"),
        "forbidden_necromancy" => format!("{a} пойман за изучением запретной некромантии ({loc})"),
        "arcane_breakthrough" => format!("{a} освоил редкое заклинание ({loc})"),
        "legendary_forging" => format!("{a} выковал легендарный клинок ({loc})"),
        "alchemy_mastery" => format!("{a} сварил редкий эликсир ({loc})"),
        "local_uprising" => format!("В {loc} вспыхнули волнения!"),
        "tavern_brawl" => format!("{a} и {b} устроили драку в таверне ({loc})"),
        "honor_duel" => format!("{a} вызвал {b} на поединок чести ({loc})"),
        "dragon_sighting" => format!("Над {loc} заметили дракона!"),
        "caravan_ambush" => format!("Бандиты напали на караван близ {loc} ({a} спасся)"),
        "midnight_pact" => format!("{a} и {b} заключили тайный сговор ночью ({loc})"),
        "lost_livestock" => format!("У {a} пропал скот у окраин {loc}"),
        "harvest_surplus" => format!("Богатый урожай принёс достаток в {loc}"),
        "khajiit_caravan_arrival" => format!("Караван каджитов разбил лагерь у стен {loc}"),
        "civil_war_skirmish" => format!("Стычка Гражданской войны вспыхнула близ {loc}"),
        "guild_wage_dispute" => format!("Спор о плате и пошлинах всколыхнул {loc}"),
        "dwemer_tremor" => format!("{a} сообщил о подземных толчках двемерских руин близ {loc}"),
        "night_beast_sighting" => format!("{a} предупреждает о ночных зверях близ {loc}"),
        "settlement_unrest" => format!("В {loc} растёт недовольство: {a} и {b} требуют усилить стражу"),
        "timber_tariff_dispute" => format!("Спор о пошлинах на лес задержал обозы в {loc}"),
        "ore_vein_strike" => format!("Найдена богатая жила руды близ {loc}"),
        "waking_nightmares" => format!("Жителей {loc} мучают ночные кошмары"),
        _ => {
            // Fallback for any dynamic/procedural event_kind: localize common English verbs cleanly
            let s = &out.hud_summary;
            if s.contains("Timber tariff") {
                format!("Спор о пошлинах на лес задержал обозы ({loc})")
            } else if s.contains("Rich ore vein") {
                format!("Найдена богатая жила руды ({loc})")
            } else if s.contains("Waking nightmares") {
                format!("Жителей мучают ночные кошмары ({loc})")
            } else if s.contains("Rowdy tavern brawl") {
                format!("В таверне вспыхнула шумная драка ({loc})")
            } else if s.contains("Khajiit caravan") {
                format!("Караван каджитов торгует у стен ({loc})")
            } else if s.contains("Bandits ambushed") {
                format!("Бандиты напали на караван близ {loc}")
            } else if s.contains("dragon was sighted") {
                format!("Над {loc} заметили дракона!")
            } else {
                format!("Событие в {loc}: {a}")
            }
        }
    }
}