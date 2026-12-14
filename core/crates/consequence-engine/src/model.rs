//! Pure, game-agnostic domain models for `consequence-engine`.
//!
//! ZERO dependency on any Knowledge Graph implementation, Save-DAG, or game transport.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

/// Error type for `consequence-engine` ports and orchestration.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("knowledge adapter error: {0}")]
    KnowledgeAdapter(String),
    #[error("game stream adapter error: {0}")]
    GameStreamAdapter(String),
    #[error("llm director error: {0}")]
    LlmDirector(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
}

pub type EngineResult<T> = Result<T, EngineError>;

/// Lightweight reference to an actor/NPC returned by `KnowledgeAdapterPort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorRef {
    pub actor_id: String,
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub factions: Vec<String>,
    #[serde(default)]
    pub is_dead: bool,
}

/// Minimal read-only context snapshot fetched from any host Knowledge Graph via `KnowledgeAdapterPort`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeSnapshot {
    pub location_id: String,
    pub location_name: String,
    #[serde(default)]
    pub local_actors: Vec<ActorRef>,
    #[serde(default)]
    pub recent_facts: Vec<String>,
    #[serde(default)]
    pub player_standing: f32,
    /// Optional actual player character name (e.g. "James", "Skif") so courier letters and
    /// director prompts address the player personally instead of generic titles.
    #[serde(default)]
    pub player_name: Option<String>,
    /// Recent active and completed player quests (vanilla + AI-authored) so the Orchestrator
    /// can weave narrative follow-ups and sequels.
    #[serde(default)]
    pub player_quests: Vec<String>,
}

/// Normalized world/simulation event entering the `ConsequenceDirector` from any game stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboundWorldSignal {
    pub signal_id: String,
    pub game_id: String,
    pub event_kind: String,
    pub category: String,
    pub location_id: String,
    pub location_name: String,
    pub summary: String,
    #[serde(default)]
    pub primary_actor_id: Option<String>,
    #[serde(default)]
    pub primary_actor_name: Option<String>,
    #[serde(default)]
    pub secondary_actor_id: Option<String>,
    #[serde(default)]
    pub secondary_actor_name: Option<String>,
    /// 0.0 .. 1.0 importance score used by `ConsequencePolicy::min_significance`.
    #[serde(default = "default_significance")]
    pub significance: f32,
    pub game_time_hours: f64,
    #[serde(default)]
    pub metadata: HashMap<String, serde_json::Value>,
}

fn default_significance() -> f32 {
    0.75
}

/// Abstract knowledge write-back intent emitted by `ConsequenceDirector` and translated by the host's
/// `KnowledgeAdapterPort` into its native storage (e.g. SQLite Save-DAG `GraphDelta`s or UE5/Zone KG).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KnowledgeWriteIntent {
    SettlementAftermath {
        node_id: String,
        label: String,
        location_id: String,
        summary: String,
        #[serde(default)]
        metadata: HashMap<String, serde_json::Value>,
    },
    ActorMemoryFact {
        node_id: String,
        actor_id: String,
        summary: String,
        #[serde(default)]
        hud_memory_notice: Option<String>,
    },
    ActorRelationshipDelta {
        source_actor_id: String,
        target_actor_id: String,
        delta: f32,
        reason: String,
    },
}

/// Abstract game-agnostic directive dispatched via `GameStreamAdapterPort`.
///
/// The host game adapter translates these into native engine commands (e.g. Skyrim `SpawnCourierNote` +
/// `SpawnCustomItem` + HUD, or S.T.A.L.K.E.R. 2 PDA contract + UE5 artifact spawn + A-Life reaction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameDirective {
    DeliverContract {
        quest_id: String,
        sender: String,
        title: String,
        body: String,
        target_location_id: String,
        reward_currency: i32,
    },
    SpawnCustomArtifact {
        item_id: String,
        base_archetype_id: String,
        custom_name: String,
        lore_description: String,
        power_multiplier: f32,
        value_bonus: i32,
        #[serde(default)]
        target_actor_id: Option<String>,
        target_location_id: String,
    },
    NotifyPlayer {
        category: String,
        title: String,
        summary: String,
        detail: String,
        game_time_hours: f64,
    },
    AgentReactionDirective {
        actor_id: String,
        location_id: String,
        reaction_prompt: String,
        urgency: f32,
    },
    /// Spawns one or more NPCs/creatures/patrols at `location_id` (semantic `archetype_id`
    /// resolved by the host game adapter; zero game-specific FormIDs in engine core).
    SpawnActors {
        encounter_id: String,
        archetype_id: String,
        #[serde(default = "default_one")]
        count: u32,
        #[serde(default)]
        custom_name: Option<String>,
        location_id: String,
        #[serde(default)]
        hostile_to_player: bool,
        #[serde(default)]
        faction_tag: Option<String>,
    },
    /// Spawns a live multi-sided battle/skirmish at `location_id` (e.g., Orcs vs. Frost Trolls
    /// in Skyrim, or Duty vs. Bloodsuckers in S.T.A.L.K.E.R. 2).
    SpawnSkirmish {
        encounter_id: String,
        location_id: String,
        side_a_archetype_id: String,
        #[serde(default = "default_two")]
        side_a_count: u32,
        #[serde(default)]
        side_a_label: Option<String>,
        side_b_archetype_id: String,
        #[serde(default = "default_two")]
        side_b_count: u32,
        #[serde(default)]
        side_b_label: Option<String>,
        #[serde(default)]
        summary: String,
    },
    /// High-level declarative quest authoring handle (M19): registers a complete multi-stage
    /// quest with activation trigger, chained objectives, failure rules, bundled spawns, and
    /// success/failure outcome bundles. Zero raw game FormIDs or engine plumbing.
    AuthorQuest(Box<QuestBlueprint>),
}

impl GameDirective {
    pub fn kind(&self) -> &'static str {
        match self {
            GameDirective::DeliverContract { .. } => "deliver_contract",
            GameDirective::SpawnCustomArtifact { .. } => "spawn_custom_artifact",
            GameDirective::NotifyPlayer { .. } => "notify_player",
            GameDirective::AgentReactionDirective { .. } => "agent_reaction_directive",
            GameDirective::SpawnActors { .. } => "spawn_actors",
            GameDirective::SpawnSkirmish { .. } => "spawn_skirmish",
            GameDirective::AuthorQuest(_) => "author_quest",
        }
    }
}

/// How an authored quest transitions from `Dormant` to `Active` (M19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "trigger", rename_all = "snake_case")]
pub enum QuestActivationTrigger {
    /// Starts immediately upon authoring.
    Immediate,
    /// Stays `Dormant` until the player opens & reads the specified courier letter / book.
    OnReadLetter { letter_id: String },
    /// Stays `Dormant` until the player speaks with the specified NPC.
    OnTalkToNpc {
        npc_id: String,
        #[serde(default)]
        location_id: Option<String>,
    },
    /// Stays `Dormant` until the player enters the specified location.
    OnEnterLocation { location_id: String },
    /// Stays `Dormant` until the player acquires the specified quest item.
    OnAcquireItem { item_id: String },
}

/// Completion rule for a single stage inside a multi-stage `QuestBlueprint` (M19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum QuestObjectiveRule {
    KillTarget {
        target_tag: String,
        target_name: String,
    },
    TalkToNpc {
        npc_id: String,
        npc_name: String,
        #[serde(default)]
        location_id: Option<String>,
    },
    ReadLetter {
        letter_id: String,
    },
    AcquireItem {
        item_tag: String,
        item_name: String,
    },
    DeliverItem {
        item_tag: String,
        recipient_npc_id: String,
        recipient_name: String,
    },
    VisitLocation {
        location_id: String,
    },
    ClearSkirmish {
        skirmish_tag: String,
        location_id: String,
    },
}

/// Condition that immediately fails an active (or dormant) quest (M19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum QuestFailureRule {
    /// A protected NPC or quest-giver died.
    NpcDied {
        npc_tag: String,
        npc_name: String,
    },
    /// In-game calendar time exceeded `deadline_hours`.
    TimeExpired { deadline_hours: f64 },
    /// Player was caught committing a crime in the patron's settlement.
    CrimeCommittedIn { location_id: String },
}

/// One stage in a chained multi-stage quest (M19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestStageSpec {
    pub stage_id: String,
    pub summary: String,
    pub objective: QuestObjectiveRule,
    /// Directives automatically materialized through `ScenarioExecutionRouter` when this stage begins.
    #[serde(default)]
    pub on_enter_spawns: Vec<GameDirective>,
}

/// Outcome bundle applied on quest completion or failure (M19).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestOutcomeSpec {
    #[serde(default)]
    pub reward_currency: i32,
    #[serde(default)]
    pub reward_item_tag: Option<String>,
    #[serde(default)]
    pub reputation_delta: f32,
    pub aftermath_summary: String,
}

/// High-level declarative quest blueprint authored by the Orchestrator (M19).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestBlueprint {
    pub quest_id: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub issuer_npc_id: Option<String>,
    pub issuer_name: String,
    pub location_id: String,
    pub activation: QuestActivationTrigger,
    /// Directives dispatched immediately upon authoring (e.g., `DeliverContract` courier letter
    /// that carries `letter_id` matching `QuestActivationTrigger::OnReadLetter`).
    #[serde(default)]
    pub opening_directives: Vec<GameDirective>,
    pub stages: Vec<QuestStageSpec>,
    #[serde(default)]
    pub failure_rules: Vec<QuestFailureRule>,
    pub on_success: QuestOutcomeSpec,
    pub on_failure: QuestOutcomeSpec,
    /// Optional provenance tag when authored as an `[EXPERIMENTAL]` sequel to a completed quest.
    #[serde(default)]
    pub source_quest_id: Option<String>,
}

fn default_one() -> u32 {
    1
}

fn default_two() -> u32 {
    2
}

/// Composite scenario execution request submitted to `ConsequenceDirector::execute_scenario`
/// (e.g. from the Director Scenario Execution Router, LLM Director, or Dev MCP).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioDirectiveRequest {
    #[serde(default)]
    pub scenario_id: Option<String>,
    pub location_id: String,
    #[serde(default)]
    pub location_name: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub knowledge_writes: Vec<KnowledgeWriteIntent>,
    pub directives: Vec<GameDirective>,
}

/// Optional bespoke consequence draft returned by `DirectorLlmPort`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmConsequenceDraft {
    pub aftermath_summary: String,
    #[serde(default)]
    pub local_actor_memory: Option<String>,
    #[serde(default)]
    pub contract_sender: Option<String>,
    #[serde(default)]
    pub contract_title: Option<String>,
    #[serde(default)]
    pub contract_body: Option<String>,
    #[serde(default)]
    pub reward_currency: Option<i32>,
    #[serde(default)]
    pub custom_item_name: Option<String>,
    #[serde(default)]
    pub custom_item_lore: Option<String>,
    #[serde(default)]
    pub base_archetype_id: Option<String>,
    #[serde(default)]
    pub power_multiplier: Option<f32>,
    #[serde(default)]
    pub agent_reaction_prompt: Option<String>,
    /// Optional additional scenario directives proposed by the LLM Director (e.g., `SpawnActors`, `SpawnSkirmish`).
    #[serde(default)]
    pub extra_directives: Vec<GameDirective>,
    /// Optional full multi-stage quest blueprint authored by the LLM Director (M19).
    #[serde(default)]
    pub authored_quest: Option<QuestBlueprint>,
    /// Optional rationale when the LLM Director intentionally decides NOT to author a sequel
    /// for a completed player quest (`[EXPERIMENTAL]` quest follow-up mode).
    #[serde(default)]
    pub skip_sequel_reason: Option<String>,
}

/// Concrete cascading consequence plan produced, committed, and dispatched by `ConsequenceDirector`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsequencePlan {
    pub consequence_id: String,
    pub source_signal_id: String,
    pub template_id: String,
    pub game_id: String,
    pub generated_by_llm: bool,
    pub location_id: String,
    pub location_name: String,
    #[serde(default)]
    pub primary_actor_id: Option<String>,
    #[serde(default)]
    pub primary_actor_name: Option<String>,
    pub aftermath_summary: String,
    #[serde(default)]
    pub knowledge_writes: Vec<KnowledgeWriteIntent>,
    #[serde(default)]
    pub game_directives: Vec<GameDirective>,
    #[serde(default)]
    pub commit_ref: Option<String>,
    pub game_time_hours: f64,
}

fn default_true() -> bool {
    true
}

/// Rate-limiting and mode configuration for `ConsequenceDirector`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsequencePolicy {
    pub enabled: bool,
    pub use_llm: bool,
    pub min_significance: f32,
    pub cooldown_secs: u64,
    pub max_per_session: usize,
    /// `[EXPERIMENTAL]` Allow the LLM Orchestrator to evaluate completed player quests and
    /// optionally author narrative follow-up / sequel quests (journal#393).
    #[serde(default = "default_true")]
    pub experimental_quest_sequels: bool,
}

impl Default for ConsequencePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            use_llm: true,
            min_significance: 0.70,
            cooldown_secs: 45,
            max_per_session: 25,
            experimental_quest_sequels: true,
        }
    }
}

/// Reason why a signal was skipped or accepted by `ConsequenceDirector::evaluate_signal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EvaluationOutcome {
    Triggered {
        plan: Box<ConsequencePlan>,
        dispatched_count: usize,
    },
    Skipped {
        reason: String,
    },
}

/// Runtime observability snapshot exposed to Dashboard & Android Companion App.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectorStatus {
    pub game_id: String,
    pub policy: ConsequencePolicy,
    pub total_generated: usize,
    pub llm_generated: usize,
    pub template_generated: usize,
    pub seconds_until_next_eligible: u64,
}
