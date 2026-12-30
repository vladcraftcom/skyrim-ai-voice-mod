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

/// Hard cap on iterative cascading consequence depth (M24-3, journal#457).
pub const MAX_CASCADE_DEPTH: u8 = 3;

impl InboundWorldSignal {
    /// Returns the parent `consequence_id` if this signal was emitted as a cascade child.
    pub fn parent_consequence_id(&self) -> Option<String> {
        self.metadata
            .get("parent_consequence_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
    }

    /// Returns the cascade depth (`0` for root signals, `1..=MAX_CASCADE_DEPTH` for children).
    pub fn cascade_depth(&self) -> u8 {
        self.metadata
            .get("cascade_depth")
            .and_then(|v| v.as_u64())
            .map(|n| n.min(u8::MAX as u64) as u8)
            .unwrap_or(0)
    }

    /// Attaches parent consequence lineage (`parent_consequence_id`, `cascade_depth`).
    pub fn with_cascade(mut self, parent_id: impl Into<String>, depth: u8) -> Self {
        self.metadata.insert(
            "parent_consequence_id".into(),
            serde_json::Value::String(parent_id.into()),
        );
        self.metadata
            .insert("cascade_depth".into(), serde_json::json!(depth));
        self
    }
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
        /// M26-3 (journal#528, #533): Canonical root arc ID for distinct-arc courier batching & unified titles.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arc_id: Option<String>,
        /// M26-3 (journal#533): 1-based chronological part number within the arc (`ч.1`/`P.1`, `ч.2`/`P.2`, ...).
        #[serde(default)]
        part_number: u8,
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
    /// M24-4 (#462, #463): Teaches the player an existing vanilla Skyrim spell by semantic key
    /// (resolved via `SkyrimArchetypeRegistry`; NO procedural custom spells).
    GrantSpell {
        spell_key: String,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 (#462, #463): Unlocks an existing vanilla Dragon Shout / Words of Power by semantic key.
    GrantShout {
        shout_key: String,
        #[serde(default = "default_one_u8")]
        unlock_words: u8,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 (#462): Grants targeted skill XP in one of Skyrim's 18 vanilla skills.
    GrantSkillXp {
        skill_name: String,
        xp_amount: f32,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 (#462): Grants perk point(s) upon completing a major arc.
    GrantPerkPoints {
        #[serde(default = "default_one")]
        count: u32,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 (#463): Toggles follow/escort/herding AI on a quest target (e.g. lost goat/sheep/NPC)
    /// and optionally enables Activate-to-Follow herding until arrival at `destination_location_id`.
    SetFollowPlayer {
        actor_tag: String,
        actor_name: String,
        #[serde(default = "default_true")]
        enable: bool,
        #[serde(default)]
        destination_location_id: Option<String>,
        #[serde(default = "default_true")]
        activate_to_follow: bool,
    },
    /// M26-3 (journal#528, #519): Advances an active native in-game quest stage automatically
    /// when its world arc progresses on or off-screen.
    AdvanceQuest {
        quest_id: String,
        stage_index: u32,
        objective_summary: String,
    },
    /// M26-3 (journal#528, #519): Completes or resolves an active native in-game quest when
    /// its world arc finishes (including autonomous off-screen resolution).
    CompleteQuest {
        quest_id: String,
        /// `"completed"` | `"failed"` | `"resolved_autonomously"`
        outcome: String,
        summary: String,
    },
    /// M29-1 (journal#488): Spawns a road/ambient or quest NPC out of line-of-sight with a
    /// pre-authored branching dialogue tree and KG-scoped world knowledge (strictly game-agnostic).
    SpawnBranchingNpc {
        encounter_id: String,
        npc_name: String,
        archetype_id: String,
        role_label: String,
        location_id: String,
        #[serde(default = "default_out_of_sight_m")]
        out_of_sight_distance_m: f32,
        dialogue_tree: BranchingDialogueTreeSpec,
        #[serde(default)]
        kg_knowledge_ids: Vec<String>,
    },
}

fn default_out_of_sight_m() -> f32 {
    32.0
}

/// Game-agnostic branching dialogue choice specification authored by the Orchestrator (M29-1, #488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchingChoiceSpec {
    pub choice_id: String,
    pub player_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quest_hook_id: Option<String>,
    #[serde(default)]
    pub mood_delta: i8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rumor_node_id: Option<String>,
}

/// Game-agnostic branching dialogue node authored by the Orchestrator (M29-1, #488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchingNodeSpec {
    pub node_id: String,
    pub speaker_text: String,
    #[serde(default)]
    pub choices: Vec<BranchingChoiceSpec>,
}

/// Game-agnostic 3-level branching dialogue tree authored by the Orchestrator (M29-1, #488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchingDialogueTreeSpec {
    pub tree_id: String,
    pub greeting: String,
    pub root_node_id: String,
    pub nodes: Vec<BranchingNodeSpec>,
}

/// Builds a lore-grounded road/ambient or quest NPC with a 3-level branching dialogue tree
/// anchored to live KG rumor/consequence IDs (M29-1, journal#488).
pub fn build_branching_encounter_npc(
    encounter_id: impl Into<String>,
    npc_name: impl Into<String>,
    archetype_id: impl Into<String>,
    role_label: impl Into<String>,
    location_id: impl Into<String>,
    rumor_headline: impl Into<String>,
    kg_knowledge_ids: Vec<String>,
    quest_hook_id: Option<String>,
) -> GameDirective {
    let encounter_id = encounter_id.into();
    let npc_name = npc_name.into();
    let archetype_id = archetype_id.into();
    let role_label = role_label.into();
    let location_id = location_id.into();
    let rumor_headline = rumor_headline.into();
    let primary_rumor = kg_knowledge_ids.first().cloned();
    let tree_id = format!("tree_{encounter_id}");

    let root = BranchingNodeSpec {
        node_id: "root".into(),
        speaker_text: format!(
            "Hail, traveler. I am {npc_name}, a {role_label} just off the road from {location_id}. Have you heard? {rumor_headline}"
        ),
        choices: vec![
            BranchingChoiceSpec {
                choice_id: "ask_details".into(),
                player_label: "Tell me everything you saw on the road.".into(),
                next_node_id: Some("details".into()),
                quest_hook_id: None,
                mood_delta: 4,
                rumor_node_id: primary_rumor.clone(),
            },
            BranchingChoiceSpec {
                choice_id: "ask_work".into(),
                player_label: "Is there coin or work in this for a capable traveler?".into(),
                next_node_id: Some("hook".into()),
                quest_hook_id: quest_hook_id.clone(),
                mood_delta: 2,
                rumor_node_id: None,
            },
            BranchingChoiceSpec {
                choice_id: "farewell".into(),
                player_label: "Safe travels. I must keep moving.".into(),
                next_node_id: None,
                quest_hook_id: None,
                mood_delta: 0,
                rumor_node_id: None,
            },
        ],
    };

    let details = BranchingNodeSpec {
        node_id: "details".into(),
        speaker_text: format!(
            "Folks in {location_id} are whispering about it at every inn: {rumor_headline}. Watch your back if you head that way."
        ),
        choices: vec![
            BranchingChoiceSpec {
                choice_id: "offer_help".into(),
                player_label: "I'll look into it myself.".into(),
                next_node_id: Some("hook".into()),
                quest_hook_id: quest_hook_id.clone(),
                mood_delta: 6,
                rumor_node_id: primary_rumor.clone(),
            },
            BranchingChoiceSpec {
                choice_id: "part_ways".into(),
                player_label: "Thanks for the warning. Farewell.".into(),
                next_node_id: None,
                quest_hook_id: None,
                mood_delta: 1,
                rumor_node_id: None,
            },
        ],
    };

    let hook = BranchingNodeSpec {
        node_id: "hook".into(),
        speaker_text: if let Some(ref qid) = quest_hook_id {
            format!(
                "If you're heading toward {location_id}, ask around about {qid}. Someone there will pay well for a steady blade."
            )
        } else {
            format!(
                "No formal contract from me, friend — just a warning from the road. Keep your eyes open near {location_id}."
            )
        },
        choices: vec![BranchingChoiceSpec {
            choice_id: "accept_lead".into(),
            player_label: "I'll remember that. Safe roads.".into(),
            next_node_id: None,
            quest_hook_id,
            mood_delta: 3,
            rumor_node_id: primary_rumor,
        }],
    };

    GameDirective::SpawnBranchingNpc {
        encounter_id,
        npc_name,
        archetype_id,
        role_label: role_label.clone(),
        location_id,
        out_of_sight_distance_m: 32.0,
        dialogue_tree: BranchingDialogueTreeSpec {
            tree_id,
            greeting: format!("A {role_label} approaches along the road."),
            root_node_id: "root".into(),
            nodes: vec![root, details, hook],
        },
        kg_knowledge_ids,
    }
}

fn default_one_u8() -> u8 {
    1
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
            GameDirective::GrantSpell { .. } => "grant_spell",
            GameDirective::GrantShout { .. } => "grant_shout",
            GameDirective::GrantSkillXp { .. } => "grant_skill_xp",
            GameDirective::GrantPerkPoints { .. } => "grant_perk_points",
            GameDirective::SetFollowPlayer { .. } => "set_follow_player",
            GameDirective::AdvanceQuest { .. } => "advance_quest",
            GameDirective::CompleteQuest { .. } => "complete_quest",
            GameDirective::SpawnBranchingNpc { .. } => "spawn_branching_npc",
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
    /// M24-4 (#463): Herd or escort an actor (lost goat/sheep/dog/NPC) to `destination_location_id`.
    EscortToLocation {
        actor_tag: String,
        actor_name: String,
        destination_location_id: String,
    },
}

/// Non-linear DAG branch transition edge from a `QuestStageSpec` to a target `stage_id` (M24-4, #464).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestBranchEdge {
    pub choice_label: String,
    pub trigger_keyword: String,
    pub next_stage_id: String,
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
    /// Optional non-linear DAG branch edges (M24-4, #464).
    #[serde(default)]
    pub branches: Vec<QuestBranchEdge>,
    /// When true, completing this stage finishes the quest cleanly even if other branch epilogue
    /// stages appear later in `stages` (M24-4, #464).
    #[serde(default)]
    pub is_terminal: bool,
}

/// Outcome bundle applied on quest completion or failure (M19 / M24-4).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestOutcomeSpec {
    #[serde(default)]
    pub reward_currency: i32,
    #[serde(default)]
    pub reward_item_tag: Option<String>,
    #[serde(default)]
    pub reputation_delta: f32,
    pub aftermath_summary: String,
    /// M24-4 (#462, #463): Non-monetary knowledge/ability/escort reward directives (`GrantSpell`,
    /// `GrantShout`, `GrantSkillXp`, `GrantPerkPoints`, etc.).
    #[serde(default)]
    pub reward_directives: Vec<GameDirective>,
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
    /// Parent consequence ID if this consequence cascaded from an earlier consequence (M24-3, #457).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_consequence_id: Option<String>,
    /// Cascade depth (`0` = root, `1..=3` = iterative follow-up / timeout resolution).
    #[serde(default)]
    pub cascade_depth: u8,
    /// Lifecycle status: `"active"`, `"cascaded"`, `"resolved_by_player"`, `"resolved_autonomously"`.
    #[serde(default = "default_active_status")]
    pub resolution_status: String,
    /// Optional in-game hour deadline after which an ignored consequence resolves autonomously.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_game_time: Option<f64>,
    /// M26-3 (journal#528, #533): Root arc identifier shared by all cascade stages in the same chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_arc_id: Option<String>,
    /// M26-3 (journal#533): Canonical base title shared across all letters in this arc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arc_base_title: Option<String>,
}

fn default_active_status() -> String {
    "active".to_string()
}

fn default_true() -> bool {
    true
}

fn default_per_arc_cooldown_secs() -> u64 {
    180
}

/// Rate-limiting and mode configuration for `ConsequenceDirector`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsequencePolicy {
    pub enabled: bool,
    pub use_llm: bool,
    pub min_significance: f32,
    pub cooldown_secs: u64,
    /// M26-3 (journal#528, #503): Minimum seconds before the SAME storyline/arc can advance again
    /// (5x-10x longer than global `cooldown_secs`, e.g. 180s Extreme / 900s Normal), while
    /// independent arcs in other holds continue generating in parallel.
    #[serde(default = "default_per_arc_cooldown_secs")]
    pub per_arc_cooldown_secs: u64,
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
            per_arc_cooldown_secs: 180,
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

/// Scope of an autonomous agent reacting in the `Decisions` layer (M27-2, journal#523).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorScope {
    /// An in-world NPC (Jarl, guild leader, merchant, resident) inside the playable province.
    InSkyrimNpc,
    /// An off-stage macro ruler/faction (e.g. Great House Redoran, Imperial Elder Council, King of Daggerfall).
    MacroRuler,
}

/// Concrete autonomous action chosen by a blast-radius actor (M27-2, journal#523).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionActionKind {
    IssueDecree,
    DispatchPatrol,
    ShiftTariffs,
    OfferContract,
    SpreadRumor,
    Inaction,
}

/// Candidate actor woken inside a consequence's blast radius to evaluate an autonomous reaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionCandidate {
    pub actor_id: String,
    pub actor_name: String,
    pub actor_scope: ActorScope,
    pub location_id: String,
    #[serde(default)]
    pub role: Option<String>,
    /// Current emotional well-being score (`0..=100`, default `50`, journal#502).
    #[serde(default = "default_mood_score")]
    pub mood_score: u8,
    #[serde(default)]
    pub motivations: Vec<String>,
}

fn default_mood_score() -> u8 {
    50
}

/// First-class `Decision` primitive committed to the Knowledge Graph and linked to its triggering `Consequence`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorDecision {
    pub decision_id: String,
    pub trigger_consequence_id: String,
    pub deciding_actor_id: String,
    pub deciding_actor_name: String,
    pub actor_scope: ActorScope,
    pub action_kind: DecisionActionKind,
    pub rationale: String,
    #[serde(default)]
    pub mood_delta: i16,
    #[serde(default)]
    pub spawned_directives: Vec<GameDirective>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_ref: Option<String>,
    pub game_time_hours: f64,
}
