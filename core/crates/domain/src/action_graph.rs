//! Standalone Game-Agnostic NPC Action Graph & Behavior Pipeline Schema (M51-1, journal#906, #907).
//!
//! Deliberately decoupled from BOTH the Knowledge Graph (`KnowledgeGraphPort`) and any
//! game-specific adapter. Any NPC-controlling AI agent in any game world (RPG, shooter,
//! immersive sim) can compose compact, bounded, cycle-free action DAGs on the fly.

use crate::behavior_protocols::SocialVerificationRequest;
use crate::model::EntityId;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Default maximum nodes permitted in a single agent-generated action pipeline (high safety fuse).
pub const DEFAULT_MAX_ACTION_GRAPH_NODES: usize = 64;

/// Default maximum cascade depth (high safety fuse; anti-ping-pong prevents infinite loops).
pub const DEFAULT_MAX_CASCADE_DEPTH: u8 = 30;

/// Entity type for typed multi-agent Action Graph handoff (`journal#1048`).
/// Currently `Npc` is the primary executable handoff target; extensible to `Item`, `Quest`, `Location`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffEntityType {
    Npc,
    Item,
    Quest,
    Location,
}

impl HandoffEntityType {
    pub fn from_str_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "npc" => Some(Self::Npc),
            "item" => Some(Self::Item),
            "quest" => Some(Self::Quest),
            "location" => Some(Self::Location),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Npc => "npc",
            Self::Item => "item",
            Self::Quest => "quest",
            Self::Location => "location",
        }
    }
}

/// Hard upper bound on serialized `HandoffTarget::expected_artifact` JSON bytes (M66-1, journal#1156, #1157).
pub const MAX_EXPECTED_ARTIFACT_BYTES: usize = 2048;

/// Mandatory typed handoff target identifying which entity owns the next segment
/// of a shared multi-agent Action Graph (`journal#1048`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffTarget {
    pub entity_type: HandoffEntityType,
    pub entity_id: String,
    /// Optional free-form JSON describing an expected item/artifact and its characteristics
    /// for the next responsible party to evaluate in character (`journal#1156`, `#1157`, `#1162`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_artifact: Option<serde_json::Value>,
}

/// Compact summary of one previously executed segment in a multi-agent shared Action Graph,
/// automatically propagated to the next responsible agent's prompt context (`journal#1048`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriorGraphSegment {
    pub plan_id: String,
    pub actor_id: EntityId,
    pub actor_name: String,
    pub trigger_summary: String,
    pub executed_steps: Vec<String>,
    #[serde(default)]
    pub spoken_summary: Option<String>,
}

/// Game-agnostic movement urgency / pace for physical NPC locomotion primitives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementPace {
    /// Calm, everyday walking pace (casual errands, routine conversation).
    #[default]
    Walk,
    /// Brisk running pace (urgent personal news, e.g. dismissal or family emergency).
    Run,
    /// Maximum urgent sprint pace (imminent danger, attack, calling for immediate help).
    Sprint,
}

impl MovementPace {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Run => "run",
            Self::Sprint => "sprint",
        }
    }

    /// Maps to normalized `[0.0..=1.0]` walk/run speed factor for game navmesh pathing.
    pub fn to_walk_run_percent(&self) -> f32 {
        match self {
            Self::Walk => 0.45,
            Self::Run => 1.0,
            Self::Sprint => 1.0,
        }
    }

    pub fn is_urgent(&self) -> bool {
        matches!(self, Self::Sprint)
    }
}

/// Structured outcome tag returned by a `TalkToNpc` node to drive conditional branching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueOutcomeTag {
    Confirmed,
    Denied,
    ReferredTo,
    Refused,
    Hostile,
    Neutral,
}

impl DialogueOutcomeTag {
    pub fn from_str_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "confirmed" | "confirm" | "true" | "yes" => Self::Confirmed,
            "denied" | "deny" | "false" | "no" | "lie" => Self::Denied,
            "referred_to" | "referred" | "redirect" | "delegate" => Self::ReferredTo,
            "refused" | "refuse" | "dismissed" => Self::Refused,
            "hostile" | "attack" | "angry" => Self::Hostile,
            _ => Self::Neutral,
        }
    }
}

/// Direction for item or currency transfer nodes (`give` / `take` / `request`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    #[default]
    Give,
    Take,
    Request,
}

/// Composable logical predicate evaluated by `ActionKind::BranchCondition` against
/// the pipeline's blackboard variables and most recent dialogue outcome (M59-1, journal#1034).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ConditionExpr {
    /// True when `key` (with or without leading `$`) exists in the pipeline blackboard and is non-empty.
    VarExists { key: String },
    /// True when `key` equals `value` (case-insensitive trim comparison).
    VarEquals { key: String, value: String },
    /// True when `key`'s value contains `substring` (case-insensitive).
    VarContains { key: String, substring: String },
    /// True when the most recent `TalkToNpc` outcome matches `outcome`.
    OutcomeIs { outcome: DialogueOutcomeTag },
    /// Logical conjunction (all child conditions must hold).
    And { conditions: Vec<ConditionExpr> },
    /// Logical disjunction (at least one child condition must hold).
    Or { conditions: Vec<ConditionExpr> },
    /// Logical negation.
    Not { condition: Box<ConditionExpr> },
}

impl ConditionExpr {
    fn lookup_var<'a>(vars: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
        let trimmed = key.trim();
        let with_dollar = if trimmed.starts_with('$') {
            trimmed.to_string()
        } else {
            format!("${trimmed}")
        };
        let without_dollar = trimmed.trim_start_matches('$');
        vars.get(&with_dollar)
            .or_else(|| vars.get(without_dollar))
            .map(String::as_str)
    }

    /// Evaluates this logical expression against `vars` (pipeline blackboard) and `last_outcome`.
    pub fn evaluate(
        &self,
        vars: &HashMap<String, String>,
        last_outcome: Option<DialogueOutcomeTag>,
    ) -> bool {
        match self {
            Self::VarExists { key } => Self::lookup_var(vars, key)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false),
            Self::VarEquals { key, value } => Self::lookup_var(vars, key)
                .map(|v| v.trim().eq_ignore_ascii_case(value.trim()))
                .unwrap_or(false),
            Self::VarContains { key, substring } => Self::lookup_var(vars, key)
                .map(|v| {
                    v.to_lowercase()
                        .contains(&substring.trim().to_lowercase())
                })
                .unwrap_or(false),
            Self::OutcomeIs { outcome } => last_outcome == Some(*outcome),
            Self::And { conditions } => conditions.iter().all(|c| c.evaluate(vars, last_outcome)),
            Self::Or { conditions } => conditions.iter().any(|c| c.evaluate(vars, last_outcome)),
            Self::Not { condition } => !condition.evaluate(vars, last_outcome),
        }
    }
}

/// Atomic, game-agnostic behavioral primitives that any game adapter can map to its native engine.
/// Every physical/dialogue node uses built-in sequential completion semantics by default
/// (blocks until physical arrival, full multi-turn conversation, or action ack completes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionKind {
    /// Physically walk or run along navmesh to `target` (name, title, entity ID, `"player"`, or `"$referred_npc"`).
    ApproachActor {
        target: String,
        #[serde(default = "default_stop_distance")]
        stop_distance_m: f32,
        #[serde(default)]
        pace: MovementPace,
    },
    /// Summon a nearby subordinate or peer over to the executing actor's position.
    CallActorOver {
        target: String,
        #[serde(default)]
        pace: MovementPace,
    },
    /// Conduct a bounded in-character dialogue with another NPC and return a structured `DialogueOutcomeTag`.
    TalkToNpc {
        target: String,
        topic: String,
        question: String,
        #[serde(default = "default_max_dialogue_turns")]
        max_turns: u8,
    },
    /// Approach (if needed) and confront or update the player in-character with what was learned.
    ConfrontPlayer {
        topic: String,
        #[serde(default = "default_tone")]
        tone: String,
        #[serde(default)]
        pace: MovementPace,
    },
    /// Report an incident or offender to a nearby authority figure (guard, commander, leader).
    ReportToAuthority {
        authority: String,
        #[serde(default)]
        offender: String,
        #[serde(default)]
        summary: String,
    },
    /// Retreat along navmesh away from a threat actor.
    FleeFrom {
        threat: String,
        #[serde(default = "default_flee_distance")]
        distance_m: f32,
        #[serde(default = "default_flee_pace")]
        pace: MovementPace,
    },
    /// Engage a hostile target in combat.
    AttackTarget { target: String },
    /// Speak a short ambient line aloud in 3D space.
    SpeakAmbient { line: String },
    /// Scan nearby loose ground/surface items (optional keyword filter) and bind
    /// `$found_item_ref_id`, `$found_item_name`, and `$found_item_count` into the blackboard.
    ScanNearbyItems {
        #[serde(default)]
        query: Option<String>,
        #[serde(default = "default_scan_radius")]
        radius_m: f32,
    },
    /// Physically walk or run along navmesh to a loose ground/surface object (`item_ref_id`).
    ApproachObject {
        item_ref_id: String,
        #[serde(default)]
        item_name: String,
        #[serde(default = "default_stop_distance")]
        stop_distance_m: f32,
        #[serde(default)]
        pace: MovementPace,
    },
    /// Physically pick up a loose ground/surface object (`item_ref_id`) into the actor's inventory.
    /// Must only succeed when the actor is physically within reach (`<= 2.5m`).
    PickupItem {
        item_ref_id: String,
        #[serde(default)]
        item_name: String,
    },
    /// Drop an item from the actor's inventory onto the ground.
    DropItem {
        item_name: String,
        #[serde(default = "default_item_count")]
        count: u32,
    },
    /// Give or take an item with another actor (`player` or NPC).
    TransferItem {
        target: String,
        item_name: String,
        #[serde(default = "default_item_count")]
        count: u32,
        #[serde(default)]
        direction: TransferDirection,
    },
    /// Open this actor's native gift/container handover inventory UI so the player can
    /// physically place items into the actor's inventory (M67-1, journal#1169).
    OpenNpcInventory {
        #[serde(default = "default_open_inventory_mode")]
        mode: String,
    },
    /// Craft a custom AI artifact in the executing actor's inventory from the pre-registered
    /// `ArtifactCatalog` (`inspect_item_catalog`, M65).
    CraftCustomItem {
        template_id: String,
        display_name: String,
        #[serde(default)]
        lore_description: String,
        #[serde(default)]
        triggers: Vec<crate::artifacts::ArtifactTriggerKind>,
        #[serde(default)]
        effects: Vec<crate::artifacts::ArtifactEffectKind>,
        #[serde(default)]
        target_actor_id: Option<String>,
    },
    /// Give or request currency with another actor (`player` or NPC).
    TransferCurrency {
        target: String,
        amount: u32,
        #[serde(default)]
        direction: TransferDirection,
    },
    /// Deterministic logical branching node evaluated against pipeline blackboard & `last_outcome`.
    BranchCondition {
        expr: ConditionExpr,
        on_true: String,
        on_false: String,
    },
    /// Pause execution briefly (or defer if waiting for another event).
    WaitSeconds {
        #[serde(default = "default_wait_seconds")]
        seconds: u32,
    },
    /// M72 (journal#1215, #960): Join the player as an active companion/follower
    /// (optionally fighting alongside the player as a combat ally).
    RecruitCompanion {
        #[serde(default = "default_combat_ally")]
        combat_ally: bool,
    },
    /// M72 (journal#1215, #960): Leave the player's party and return to normal home AI schedule.
    DismissCompanion,
}

fn default_combat_ally() -> bool {
    true
}

fn default_scan_radius() -> f32 {
    15.0
}

fn default_item_count() -> u32 {
    1
}

fn default_stop_distance() -> f32 {
    1.8
}

fn default_flee_pace() -> MovementPace {
    MovementPace::Sprint
}

fn default_max_dialogue_turns() -> u8 {
    2
}

fn default_tone() -> String {
    "firm".to_string()
}

fn default_flee_distance() -> f32 {
    15.0
}

fn default_wait_seconds() -> u32 {
    3
}

fn default_open_inventory_mode() -> String {
    "gift".to_string()
}

/// Single node inside a directed acyclic `ActionGraphPlan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionNode {
    pub id: String,
    pub action: ActionKind,
    /// Next node ID when this action succeeds (and no more-specific `outcome_branches` entry matches).
    #[serde(default)]
    pub on_ok: Option<String>,
    /// Fallback node ID when this action fails, times out, or target is unavailable.
    #[serde(default)]
    pub on_fail: Option<String>,
    /// Optional outcome-specific branches (primarily used after `TalkToNpc`).
    #[serde(default)]
    pub outcome_branches: HashMap<DialogueOutcomeTag, String>,
}

/// Hard upper bound on serialized `ActionGraphPlan::metadata` JSON bytes (M62-1, journal#1116, #1119).
pub const MAX_ACTION_GRAPH_METADATA_BYTES: usize = 4096;

/// Complete declarative action pipeline composed by an NPC agent on the fly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionGraphPlan {
    pub plan_id: String,
    /// Shared root pipeline ID linking all decentralized multi-agent handoff segments (`journal#1048`).
    #[serde(default)]
    pub root_plan_id: Option<String>,
    pub actor_id: EntityId,
    pub trigger_summary: String,
    #[serde(default)]
    pub cascade_depth: u8,
    /// Typed next responsible entity for decentralized multi-agent graph continuation (`journal#1048`).
    #[serde(default)]
    pub next_responsible: Option<HandoffTarget>,
    /// True when the agent explicitly marks the multi-agent chain as complete (no further handoff).
    #[serde(default)]
    pub chain_complete: bool,
    /// Ordered summaries of all previous segments in this shared Action Graph (`journal#1048`).
    #[serde(default)]
    pub prior_graph_history: Vec<PriorGraphSegment>,
    /// Free-form graph-scoped JSON metadata buffer (object, array of objects, or nested JSON)
    /// readable and writable by initiating and downstream NPCs across handoffs (`journal#1114`, `#1119`).
    #[serde(default)]
    pub metadata: serde_json::Value,
    /// Optional explicit resolution when declining or deferring an incoming `expected_artifact`
    /// (`"refused"` or `"deferred"`) while preserving full NPC agency (`journal#1141`, `#1156`, `#1162`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obligation_status: Option<String>,
    /// Optional in-character reason accompanying `obligation_status` (`journal#1156`, `#1162`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obligation_reason: Option<String>,
    pub entry_node_id: String,
    pub nodes: Vec<ActionNode>,
}

/// Sanitizes an optional free-form JSON `expected_artifact` specification and enforces
/// `MAX_EXPECTED_ARTIFACT_BYTES` gracefully (`journal#1156`, `#1157`).
pub fn sanitize_expected_artifact(raw: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let val = raw?;
    if val.is_null() {
        return None;
    }
    if serde_json::to_string(val)
        .map(|s| s.len() <= MAX_EXPECTED_ARTIFACT_BYTES)
        .unwrap_or(false)
    {
        return Some(val.clone());
    }
    match val {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
                let candidate = serde_json::Value::Object(out.clone());
                if serde_json::to_string(&candidate)
                    .map(|s| s.len() > MAX_EXPECTED_ARTIFACT_BYTES)
                    .unwrap_or(true)
                {
                    out.remove(k);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(serde_json::Value::Object(out))
            }
        }
        serde_json::Value::String(s) => {
            let truncated: String = s.chars().take(MAX_EXPECTED_ARTIFACT_BYTES / 2).collect();
            Some(serde_json::Value::String(truncated))
        }
        _ => None,
    }
}

/// Appends a newly crafted `ArtifactInstance` summary into `metadata["crafted_artifacts"]`
/// so downstream NPCs in the shared Action Graph automatically receive the exact `artifact_id`,
/// `display_name`, `template_id`, `lore_description`, `owner_actor_id`, and `linked_actor_id`
/// (`M66-1`, `journal#1157`).
pub fn append_crafted_artifact_to_metadata(
    metadata: &mut serde_json::Value,
    instance: &crate::artifacts::ArtifactInstance,
) {
    let entry = serde_json::json!({
        "artifact_id": instance.artifact_id,
        "display_name": instance.display_name,
        "template_id": instance.template_id,
        "lore_description": instance.lore_description,
        "owner_actor_id": instance.owner_actor_id,
        "linked_actor_id": instance.linked_actor_id,
    });
    match &mut *metadata {
        serde_json::Value::Object(map) => {
            let arr = map
                .entry("crafted_artifacts".to_string())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let serde_json::Value::Array(items) = arr {
                if !items.iter().any(|existing| {
                    existing
                        .get("artifact_id")
                        .and_then(|v| v.as_str())
                        .map(|id| id.eq_ignore_ascii_case(&instance.artifact_id))
                        .unwrap_or(false)
                }) {
                    items.push(entry);
                }
            } else {
                *arr = serde_json::Value::Array(vec![entry]);
            }
        }
        serde_json::Value::Null => {
            *metadata = serde_json::json!({ "crafted_artifacts": [entry] });
        }
        other => {
            let prev = other.take();
            *other = serde_json::json!({
                "items": prev,
                "crafted_artifacts": [entry],
            });
        }
    }
    *metadata = sanitize_action_graph_metadata(Some(metadata));
}

/// Updates `owner_actor_id` for a previously recorded artifact inside `metadata["crafted_artifacts"]`
/// after a successful `TransferItem` step (`M66-1`, `journal#1157`).
pub fn update_crafted_artifact_owner_in_metadata(
    metadata: &mut serde_json::Value,
    artifact_id: &str,
    new_owner: &str,
) -> bool {
    let Some(arr) = metadata
        .as_object_mut()
        .and_then(|m| m.get_mut("crafted_artifacts"))
        .and_then(|v| v.as_array_mut())
    else {
        return false;
    };
    let mut updated = false;
    for item in arr.iter_mut() {
        if let Some(obj) = item.as_object_mut()
            && obj
                .get("artifact_id")
                .and_then(|v| v.as_str())
                .map(|id| id.eq_ignore_ascii_case(artifact_id))
                .unwrap_or(false)
        {
            obj.insert(
                "owner_actor_id".to_string(),
                serde_json::Value::String(new_owner.to_string()),
            );
            updated = true;
        }
    }
    updated
}

/// Sanitizes an optional free-form JSON `metadata` payload and enforces `MAX_ACTION_GRAPH_METADATA_BYTES`
/// gracefully (preserving as many object keys or array elements as fit within budget).
pub fn sanitize_action_graph_metadata(raw: Option<&serde_json::Value>) -> serde_json::Value {
    let Some(val) = raw else {
        return serde_json::Value::Null;
    };
    if val.is_null() {
        return serde_json::Value::Null;
    }
    if serde_json::to_string(val)
        .map(|s| s.len() <= MAX_ACTION_GRAPH_METADATA_BYTES)
        .unwrap_or(false)
    {
        return val.clone();
    }
    match val {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
                let cur_len = serde_json::to_string(&out).map(|s| s.len()).unwrap_or(usize::MAX);
                if cur_len > MAX_ACTION_GRAPH_METADATA_BYTES {
                    out.remove(k);
                    break;
                }
            }
            if out.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::Object(out)
            }
        }
        serde_json::Value::Array(arr) => {
            let mut out = Vec::new();
            for item in arr {
                out.push(item.clone());
                let cur_len = serde_json::to_string(&out).map(|s| s.len()).unwrap_or(usize::MAX);
                if cur_len > MAX_ACTION_GRAPH_METADATA_BYTES {
                    out.pop();
                    break;
                }
            }
            if out.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::Array(out)
            }
        }
        serde_json::Value::String(s) => {
            let truncated: String = s.chars().take(MAX_ACTION_GRAPH_METADATA_BYTES / 2).collect();
            serde_json::Value::String(truncated)
        }
        other => other.clone(),
    }
}

/// Merges parent Action Graph `metadata` with child Action Graph `metadata` along a `next_responsible`
/// handoff edge (M62-1, journal#1116, #1119):
/// - `Null` on either side preserves the other side intact.
/// - `Object + Object`: shallow key merge (child extends/overrides parent; explicit `null` value deletes a key).
/// - `Array + Array`: appends unique elements from child.
/// - Mixed `Object`/`Array`: preserves both under a unified object so neither NPC's context is lost.
pub fn merge_action_graph_metadata(
    parent: &serde_json::Value,
    child: &serde_json::Value,
) -> serde_json::Value {
    if parent.is_null() {
        return sanitize_action_graph_metadata(Some(child));
    }
    if child.is_null() {
        return sanitize_action_graph_metadata(Some(parent));
    }
    let merged = match (parent, child) {
        (serde_json::Value::Object(p), serde_json::Value::Object(c)) => {
            let mut out = p.clone();
            for (k, v) in c {
                if v.is_null() {
                    out.remove(k);
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            serde_json::Value::Object(out)
        }
        (serde_json::Value::Array(p), serde_json::Value::Array(c)) => {
            let mut out = p.clone();
            for item in c {
                if !out.contains(item) {
                    out.push(item.clone());
                }
            }
            serde_json::Value::Array(out)
        }
        (serde_json::Value::Object(p), serde_json::Value::Array(c)) => {
            let mut out = p.clone();
            let key = if out.contains_key("items") {
                "added_items"
            } else {
                "items"
            };
            out.insert(key.to_string(), serde_json::Value::Array(c.clone()));
            serde_json::Value::Object(out)
        }
        (serde_json::Value::Array(p), serde_json::Value::Object(c)) => {
            let mut out = c.clone();
            out.entry("prior_items".to_string())
                .or_insert_with(|| serde_json::Value::Array(p.clone()));
            serde_json::Value::Object(out)
        }
        (_, c) => c.clone(),
    };
    sanitize_action_graph_metadata(Some(&merged))
}

/// Guardrail limits protecting the world from infinite cascades, loops, or oversized graphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionGraphGuardrails {
    pub max_nodes: usize,
    pub max_cascade_depth: u8,
}

impl Default for ActionGraphGuardrails {
    fn default() -> Self {
        Self {
            max_nodes: DEFAULT_MAX_ACTION_GRAPH_NODES,
            max_cascade_depth: DEFAULT_MAX_CASCADE_DEPTH,
        }
    }
}

/// Validation failure returned by `ActionGraphGuardrails::validate_plan`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionGraphValidationError {
    #[error("action graph has no nodes")]
    EmptyPlan,
    #[error("step #{index} ('{kind}') is invalid: {detail}")]
    InvalidStep {
        index: usize,
        kind: String,
        detail: String,
    },
    #[error("action graph exceeds max_nodes ({actual} > {limit})")]
    TooManyNodes { actual: usize, limit: usize },
    #[error("action graph exceeds max_cascade_depth ({actual} > {limit})")]
    CascadeDepthExceeded { actual: u8, limit: u8 },
    #[error("duplicate node id '{0}'")]
    DuplicateNodeId(String),
    #[error("entry_node_id '{0}' not found in nodes")]
    MissingEntryNode(String),
    #[error("node '{from}' references unknown target node '{to}'")]
    MissingTargetNode { from: String, to: String },
    #[error("action graph contains a cycle involving node '{0}'")]
    CycleDetected(String),
}

impl ActionGraphGuardrails {
    /// Validates node budget, cascade depth, referential integrity, and acyclicity (DFS).
    pub fn validate_plan(&self, plan: &ActionGraphPlan) -> Result<(), ActionGraphValidationError> {
        if plan.nodes.is_empty() {
            return Err(ActionGraphValidationError::EmptyPlan);
        }
        if plan.nodes.len() > self.max_nodes {
            return Err(ActionGraphValidationError::TooManyNodes {
                actual: plan.nodes.len(),
                limit: self.max_nodes,
            });
        }
        if plan.cascade_depth > self.max_cascade_depth {
            return Err(ActionGraphValidationError::CascadeDepthExceeded {
                actual: plan.cascade_depth,
                limit: self.max_cascade_depth,
            });
        }

        let mut index: HashMap<&str, &ActionNode> = HashMap::with_capacity(plan.nodes.len());
        for node in &plan.nodes {
            if index.insert(node.id.as_str(), node).is_some() {
                return Err(ActionGraphValidationError::DuplicateNodeId(node.id.clone()));
            }
        }

        if !index.contains_key(plan.entry_node_id.as_str()) {
            return Err(ActionGraphValidationError::MissingEntryNode(
                plan.entry_node_id.clone(),
            ));
        }

        // Referential integrity check
        for node in &plan.nodes {
            for target in node.outgoing_targets() {
                if !index.contains_key(target) {
                    return Err(ActionGraphValidationError::MissingTargetNode {
                        from: node.id.clone(),
                        to: target.to_string(),
                    });
                }
            }
        }

        // Acyclicity check via 3-color DFS (0 = unvisited, 1 = visiting, 2 = visited)
        let mut state: HashMap<&str, u8> = HashMap::with_capacity(plan.nodes.len());
        fn dfs<'a>(
            id: &'a str,
            index: &HashMap<&'a str, &'a ActionNode>,
            state: &mut HashMap<&'a str, u8>,
        ) -> Result<(), ActionGraphValidationError> {
            state.insert(id, 1);
            if let Some(node) = index.get(id) {
                for next in node.outgoing_targets() {
                    match state.get(next).copied().unwrap_or(0) {
                        1 => return Err(ActionGraphValidationError::CycleDetected(next.to_string())),
                        0 => dfs(next, index, state)?,
                        _ => {}
                    }
                }
            }
            state.insert(id, 2);
            Ok(())
        }

        for node in &plan.nodes {
            if state.get(node.id.as_str()).copied().unwrap_or(0) == 0 {
                dfs(node.id.as_str(), &index, &mut state)?;
            }
        }

        Ok(())
    }
}

impl ActionNode {
    /// Returns all unique outgoing edge target IDs from this node.
    pub fn outgoing_targets(&self) -> Vec<&str> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Some(ref ok) = self.on_ok
            && seen.insert(ok.as_str())
        {
            out.push(ok.as_str());
        }
        if let Some(ref fail) = self.on_fail
            && seen.insert(fail.as_str())
        {
            out.push(fail.as_str());
        }
        for target in self.outcome_branches.values() {
            if seen.insert(target.as_str()) {
                out.push(target.as_str());
            }
        }
        if let ActionKind::BranchCondition {
            on_true, on_false, ..
        } = &self.action
        {
            if !on_true.trim().is_empty() && seen.insert(on_true.as_str()) {
                out.push(on_true.as_str());
            }
            if !on_false.trim().is_empty() && seen.insert(on_false.as_str()) {
                out.push(on_false.as_str());
            }
        }
        out
    }
}

/// Lowers the legacy `verify_claim_with_npc` macro into a standard 3-node `ActionGraphPlan`:
/// `approach_target` -> `talk_to_npc` -> (on `Denied`: `confront_player`).
pub fn lower_social_verification_to_plan(
    actor_id: &str,
    req: &SocialVerificationRequest,
    cascade_depth: u8,
) -> ActionGraphPlan {
    let mut talk_branches = HashMap::new();
    talk_branches.insert(DialogueOutcomeTag::Denied, "confront_player".to_string());

    let plan_id = format!("plan_verify_{}", &Uuid::new_v4().simple().to_string()[..10]);
    ActionGraphPlan {
        root_plan_id: Some(plan_id.clone()),
        plan_id,
        actor_id: actor_id.to_string(),
        trigger_summary: req.claim_summary.clone(),
        cascade_depth,
        next_responsible: None,
        chain_complete: true,
        prior_graph_history: Vec::new(),
        metadata: serde_json::Value::Null,
        obligation_status: None,
        obligation_reason: None,
        entry_node_id: "approach_target".to_string(),
        nodes: vec![
            ActionNode {
                id: "approach_target".to_string(),
                action: ActionKind::ApproachActor {
                    target: req.target_npc.clone(),
                    stop_distance_m: 1.8,
                    pace: MovementPace::Run,
                },
                on_ok: Some("talk_to_target".to_string()),
                on_fail: None,
                outcome_branches: HashMap::new(),
            },
            ActionNode {
                id: "talk_to_target".to_string(),
                action: ActionKind::TalkToNpc {
                    target: req.target_npc.clone(),
                    topic: req.claim_summary.clone(),
                    question: req.question_to_ask.clone(),
                    max_turns: 3,
                },
                on_ok: None,
                on_fail: None,
                outcome_branches: talk_branches,
            },
            ActionNode {
                id: "confront_player".to_string(),
                action: ActionKind::ConfrontPlayer {
                    topic: format!("False claim denied by {}: {}", req.target_npc, req.claim_summary),
                    tone: "indignant".to_string(),
                    pace: MovementPace::Run,
                },
                on_ok: None,
                on_fail: None,
                outcome_branches: HashMap::new(),
            },
        ],
    }
}

/// Parses an `ActionGraphPlan` from raw MCP `execute_action_pipeline` tool arguments.
pub fn parse_action_graph_plan(
    actor_id: &str,
    args: &serde_json::Value,
    cascade_depth: u8,
) -> Result<ActionGraphPlan, ActionGraphValidationError> {
    let trigger_summary = args
        .get("goal")
        .or_else(|| args.get("trigger_summary"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Autonomous NPC action pipeline")
        .to_string();

    let raw_nodes = args
        .get("steps")
        .or_else(|| args.get("nodes"))
        .and_then(|v| v.as_array())
        .ok_or(ActionGraphValidationError::EmptyPlan)?;

    let mut nodes: Vec<ActionNode> = Vec::with_capacity(raw_nodes.len());
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(raw_nodes.len());
    for (idx, item) in raw_nodes.iter().enumerate() {
        let base_id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("step_{}", idx + 1));
        let id = if seen_ids.insert(base_id.clone()) {
            base_id
        } else {
            let dedup = format!("{}_{}", base_id, idx + 1);
            seen_ids.insert(dedup.clone());
            dedup
        };

        let mut action_val = item.get("action").unwrap_or(item).clone();
        if let Some(obj) = action_val.as_object_mut() {
            // Skip read-only / meta-marker step kinds if an LLM accidentally places them inside `steps`
            if obj.get("kind").and_then(|v| v.as_str()).is_some_and(|k| {
                matches!(
                    k.trim().to_ascii_lowercase().as_str(),
                    "scan_nearby_actors" | "chain_complete" | "done" | "end" | "finish" | "handoff"
                )
            }) {
                continue;
            }
            let raw_kind = obj
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let normalized_kind = match raw_kind.as_str() {
                "walk" | "run" | "sprint" | "approach" | "go_to" | "move_to" | "walk_to" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("approach_actor".to_string()),
                    );
                    "approach_actor".to_string()
                }
                "call_actor_over" => {
                    // If the LLM picked `call_actor_over` while its own `line` or `goal` says
                    // the speaker is walking/going to the target (e.g. "Иду к вам..." / "Пойти к Ярлу"),
                    // rewrite to `approach_actor` so the speaker walks to the target rather than summoning a Jarl.
                    let line_lower = obj
                        .get("line")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let goal_lower = trigger_summary.to_lowercase();
                    let speaker_is_going = [
                        "иду к",
                        "пойду",
                        "пойти",
                        "сходить",
                        "дойти",
                        "подойти",
                        "walk to",
                        "go to",
                        "head to",
                        "approach",
                    ]
                    .iter()
                    .any(|kw| line_lower.contains(kw) || goal_lower.contains(kw));
                    if speaker_is_going {
                        obj.insert(
                            "kind".to_string(),
                            serde_json::Value::String("approach_actor".to_string()),
                        );
                        "approach_actor".to_string()
                    } else {
                        "call_actor_over".to_string()
                    }
                }
                "talk" | "ask" | "speak_to" | "question" | "verify" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("talk_to_npc".to_string()),
                    );
                    "talk_to_npc".to_string()
                }
                "scan_items" | "scan_nearby" | "find_items" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("scan_nearby_items".to_string()),
                    );
                    "scan_nearby_items".to_string()
                }
                "give_item" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("transfer_item".to_string()),
                    );
                    obj.entry("direction".to_string())
                        .or_insert_with(|| serde_json::Value::String("give".to_string()));
                    "transfer_item".to_string()
                }
                "take_item" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("transfer_item".to_string()),
                    );
                    obj.entry("direction".to_string())
                        .or_insert_with(|| serde_json::Value::String("take".to_string()));
                    "transfer_item".to_string()
                }
                "give_currency" | "pay_gold" | "give_gold" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("transfer_currency".to_string()),
                    );
                    obj.entry("direction".to_string())
                        .or_insert_with(|| serde_json::Value::String("give".to_string()));
                    "transfer_currency".to_string()
                }
                "request_currency" | "request_gold" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("transfer_currency".to_string()),
                    );
                    obj.entry("direction".to_string())
                        .or_insert_with(|| serde_json::Value::String("request".to_string()));
                    "transfer_currency".to_string()
                }
                "condition" | "if" | "branch" => {
                    obj.insert(
                        "kind".to_string(),
                        serde_json::Value::String("branch_condition".to_string()),
                    );
                    "branch_condition".to_string()
                }
                _ => raw_kind,
            };
            let kind_str = normalized_kind;
            // Normalize common LLM target aliases (`target_npc`, `authority`, `npc`, `recipient`)
            let needs_target = matches!(
                kind_str.as_str(),
                "approach_actor"
                    | "talk_to_npc"
                    | "call_actor_over"
                    | "flee_from"
                    | "attack_target"
                    | "transfer_item"
                    | "transfer_currency"
            );
            let missing_target = obj
                .get("target")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .is_none_or(|s| s.is_empty());
            if needs_target && missing_target {
                let alias = ["target_npc", "authority", "npc", "recipient"]
                    .iter()
                    .find_map(|k| {
                        obj.get(*k)
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                    .or_else(|| {
                        // Fallback to a target specified on another step in the same plan, or the plan goal text
                        raw_nodes.iter().find_map(|other| {
                            let o = other.get("action").unwrap_or(other);
                            ["target", "target_npc", "authority", "npc"]
                                .iter()
                                .find_map(|k| {
                                    o.get(*k)
                                        .and_then(|v| v.as_str())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string)
                                })
                        })
                    })
                    .or_else(|| Some(trigger_summary.clone()));
                if let Some(t) = alias {
                    obj.insert("target".to_string(), serde_json::Value::String(t));
                }
            }
            if kind_str == "talk_to_npc" {
                let missing_q = obj
                    .get("question")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_none_or(|s| s.is_empty());
                if missing_q
                    && let Some(q) = ["line", "text", "message", "topic"].iter().find_map(|k| {
                        obj.get(*k)
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    })
                {
                    obj.insert("question".to_string(), serde_json::Value::String(q));
                }
                let missing_topic = obj
                    .get("topic")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_none_or(|s| s.is_empty());
                if missing_topic {
                    obj.insert(
                        "topic".to_string(),
                        serde_json::Value::String(trigger_summary.clone()),
                    );
                }
            }
            if kind_str == "speak_ambient" {
                let missing_line = obj
                    .get("line")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_none_or(|s| s.is_empty());
                if missing_line {
                    let fallback = ["summary", "text", "message"]
                        .iter()
                        .find_map(|k| {
                            obj.get(*k)
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                        .unwrap_or_else(|| trigger_summary.clone());
                    obj.insert("line".to_string(), serde_json::Value::String(fallback));
                }
            }
            if kind_str == "report_to_authority" {
                let missing_auth = obj
                    .get("authority")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_none_or(|s| s.is_empty());
                if missing_auth
                    && let Some(a) = ["target", "target_npc", "npc", "recipient"]
                        .iter()
                        .find_map(|k| {
                            obj.get(*k)
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                {
                    obj.insert("authority".to_string(), serde_json::Value::String(a));
                }
            }
            if kind_str == "confront_player" {
                let missing_topic = obj
                    .get("topic")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .is_none_or(|s| s.is_empty());
                if missing_topic {
                    let fallback = ["line", "text", "message"]
                        .iter()
                        .find_map(|k| {
                            obj.get(*k)
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                        .unwrap_or_else(|| trigger_summary.clone());
                    obj.insert("topic".to_string(), serde_json::Value::String(fallback));
                }
            }
        }
        let step_kind_for_err = action_val
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let action: ActionKind = serde_json::from_value(action_val).map_err(|err| {
            let hint = if step_kind_for_err == "branch_condition" {
                " (branch_condition requires `expr` like {\"op\":\"var_exists\",\"key\":\"found_item_ref_id\"} plus explicit `on_true` and `on_false` node IDs; for a simple sequential plan, omit `branch_condition`)"
            } else {
                ""
            };
            ActionGraphValidationError::InvalidStep {
                index: idx + 1,
                kind: step_kind_for_err,
                detail: format!("{err}{hint}"),
            }
        })?;

        let on_ok = item
            .get("on_ok")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let on_fail = item
            .get("on_fail")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let mut outcome_branches = HashMap::new();
        if let Some(map) = item.get("outcome_branches").and_then(|v| v.as_object()) {
            for (k, v) in map {
                if let Some(target_id) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    outcome_branches.insert(
                        DialogueOutcomeTag::from_str_loose(k),
                        target_id.to_string(),
                    );
                }
            }
        }

        nodes.push(ActionNode {
            id,
            action,
            on_ok,
            on_fail,
            outcome_branches,
        });
    }

    // Auto-chain sequential fallthrough for non-branch nodes when the agent omitted explicit
    // `on_ok` / `outcome_branches` on sequential steps.
    // - If NO non-branch node has explicit edges, chain every sequential step `i -> i + 1`.
    // - Even if SOME non-branch node has an explicit `on_ok` (e.g. `step_3 -> pickup_trash`),
    //   still chain `nodes[i] -> nodes[i + 1]` whenever `nodes[i + 1]` has zero incoming explicit
    //   edges (so orphaned sequential steps never silently terminate the graph after step 1,
    //   while explicit `if/else` branch entry targets remain isolated).
    let has_explicit_non_branch_edges = nodes.iter().any(|n| {
        !matches!(n.action, ActionKind::BranchCondition { .. })
            && (n.on_ok.is_some() || !n.outcome_branches.is_empty())
    });
    let mut referenced_targets: HashSet<String> = HashSet::new();
    for n in &nodes {
        if let Some(ref t) = n.on_ok {
            referenced_targets.insert(t.clone());
        }
        if let Some(ref t) = n.on_fail {
            referenced_targets.insert(t.clone());
        }
        for t in n.outcome_branches.values() {
            referenced_targets.insert(t.clone());
        }
        if let ActionKind::BranchCondition {
            on_true, on_false, ..
        } = &n.action
        {
            if !on_true.trim().is_empty() {
                referenced_targets.insert(on_true.clone());
            }
            if !on_false.trim().is_empty() {
                referenced_targets.insert(on_false.clone());
            }
        }
    }
    if nodes.len() > 1 {
        for i in 0..(nodes.len() - 1) {
            if !matches!(nodes[i].action, ActionKind::BranchCondition { .. })
                && nodes[i].on_ok.is_none()
                && nodes[i].outcome_branches.is_empty()
                && (!has_explicit_non_branch_edges || !referenced_targets.contains(&nodes[i + 1].id))
            {
                let next_id = nodes[i + 1].id.clone();
                nodes[i].on_ok = Some(next_id);
            }
        }
    }

    // Sanitize accidental LLM back-edges or dangling terminal labels (e.g. `"done"` or
    // `branch_condition.on_true` pointing backward to an earlier step) so valid DAG plans
    // are not rejected as cycles. Explicit `ActionGraphGuardrails::validate_plan` still
    // enforces strict acyclicity on any hand-constructed `ActionGraphPlan`.
    let id_to_idx: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.clone(), i))
        .collect();
    let is_forward_edge = |target: &str, cur_idx: usize| -> bool {
        id_to_idx
            .get(target)
            .is_some_and(|&target_idx| target_idx > cur_idx)
    };
    for (i, node) in nodes.iter_mut().enumerate() {
        if let Some(ref t) = node.on_ok
            && !is_forward_edge(t, i)
        {
            node.on_ok = None;
        }
        if let Some(ref t) = node.on_fail
            && !is_forward_edge(t, i)
        {
            node.on_fail = None;
        }
        node.outcome_branches
            .retain(|_, target| is_forward_edge(target, i));
        if let ActionKind::BranchCondition {
            on_true, on_false, ..
        } = &mut node.action
        {
            if !on_true.trim().is_empty() && !is_forward_edge(on_true, i) {
                on_true.clear();
            }
            if !on_false.trim().is_empty() && !is_forward_edge(on_false, i) {
                on_false.clear();
            }
        }
    }

    // Auto-insert `ApproachObject` immediately before any `PickupItem` that is not already
    // preceded by `ApproachObject`, AND auto-insert `ApproachActor` immediately before any
    // `TalkToNpc` that is not already preceded by `ApproachActor` or `CallActorOver`, rewiring
    // incoming edges so the actor always walks within reach before speaking or picking up.
    let mut entry_rewrite: HashMap<String, String> = HashMap::new();
    let mut expanded_nodes: Vec<ActionNode> = Vec::with_capacity(nodes.len() + 4);
    for node in nodes {
        let needs_approach_obj = matches!(&node.action, ActionKind::PickupItem { .. })
            && !expanded_nodes
                .last()
                .is_some_and(|prev| matches!(prev.action, ActionKind::ApproachObject { .. }))
            && expanded_nodes.len() + 1 < DEFAULT_MAX_ACTION_GRAPH_NODES;
        if needs_approach_obj
            && let ActionKind::PickupItem {
                ref item_ref_id,
                ref item_name,
            } = node.action
        {
            let mut app_id = format!("approach_before_{}", node.id);
            if seen_ids.contains(&app_id) {
                app_id = format!("approach_before_{}_{}", node.id, expanded_nodes.len());
            }
            seen_ids.insert(app_id.clone());
            entry_rewrite.insert(node.id.clone(), app_id.clone());
            expanded_nodes.push(ActionNode {
                id: app_id,
                action: ActionKind::ApproachObject {
                    item_ref_id: item_ref_id.clone(),
                    item_name: item_name.clone(),
                    stop_distance_m: default_stop_distance(),
                    pace: MovementPace::Walk,
                },
                on_ok: Some(node.id.clone()),
                on_fail: node.on_fail.clone(),
                outcome_branches: HashMap::new(),
            });
        }
        expanded_nodes.push(node);
    }
    if !entry_rewrite.is_empty() {
        for node in &mut expanded_nodes {
            let is_inserted_approach = entry_rewrite.values().any(|v| v == &node.id);
            if is_inserted_approach {
                continue;
            }
            if let Some(ref mut t) = node.on_ok
                && let Some(rewritten) = entry_rewrite.get(t)
            {
                *t = rewritten.clone();
            }
            if let Some(ref mut t) = node.on_fail
                && let Some(rewritten) = entry_rewrite.get(t)
            {
                *t = rewritten.clone();
            }
            for target in node.outcome_branches.values_mut() {
                if let Some(rewritten) = entry_rewrite.get(target) {
                    *target = rewritten.clone();
                }
            }
            if let ActionKind::BranchCondition {
                on_true, on_false, ..
            } = &mut node.action
            {
                if let Some(rewritten) = entry_rewrite.get(on_true.as_str()) {
                    *on_true = rewritten.clone();
                }
                if let Some(rewritten) = entry_rewrite.get(on_false.as_str()) {
                    *on_false = rewritten.clone();
                }
            }
        }
    }
    let mut nodes = expanded_nodes;

    // Auto-append a `TalkToNpc` follow-up step when an agent emits a plan that ends with
    // `ApproachActor` toward another NPC (not the player/self) without any `TalkToNpc` step.
    // Otherwise the NPC walks all the way to the target NPC, arrives silently, and walks away.
    let has_talk_to_npc = nodes
        .iter()
        .any(|n| matches!(n.action, ActionKind::TalkToNpc { .. }));
    if !has_talk_to_npc
        && let Some(last_target) = nodes.last().and_then(|n| match &n.action {
            ActionKind::ApproachActor { target, .. } | ActionKind::CallActorOver { target, .. } => {
                let lower = target.trim().to_ascii_lowercase();
                if lower.is_empty()
                    || lower == "player"
                    || lower == "игрок"
                    || lower == "self"
                    || lower == "protagonist"
                {
                    None
                } else {
                    Some(target.clone())
                }
            }
            _ => None,
        })
    {
        let mut talk_id = "talk_after_approach".to_string();
        if seen_ids.contains(&talk_id) {
            talk_id = format!("talk_after_approach_{}", nodes.len() + 1);
        }
        if let Some(last) = nodes.last_mut()
            && last.on_ok.is_none()
        {
            last.on_ok = Some(talk_id.clone());
        }
        nodes.push(ActionNode {
            id: talk_id,
            action: ActionKind::TalkToNpc {
                target: last_target,
                topic: trigger_summary.clone(),
                question: trigger_summary.clone(),
                max_turns: 3,
            },
            on_ok: None,
            on_fail: None,
            outcome_branches: HashMap::new(),
        });
    }

    let entry_node_id = args
        .get("entry_node_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| nodes.first().map(|n| n.id.clone()))
        .ok_or(ActionGraphValidationError::EmptyPlan)?;

    let next_responsible = validate_action_pipeline_handoff_contract(args).ok().flatten();
    let chain_complete = next_responsible.is_none();
    let metadata = sanitize_action_graph_metadata(args.get("metadata"));
    let obligation_status = args
        .get("obligation_status")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "refused" | "deferred" | "impossible_by_lore"));
    let obligation_reason = args
        .get("obligation_reason")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let plan_id = format!("plan_{}", &Uuid::new_v4().simple().to_string()[..10]);
    let plan = ActionGraphPlan {
        root_plan_id: Some(plan_id.clone()),
        plan_id,
        actor_id: actor_id.to_string(),
        trigger_summary,
        cascade_depth,
        next_responsible,
        chain_complete,
        prior_graph_history: Vec::new(),
        metadata,
        obligation_status,
        obligation_reason,
        entry_node_id,
        nodes,
    };

    ActionGraphGuardrails::default().validate_plan(&plan)?;
    Ok(plan)
}

/// Returns true if `id` is a pure machine/game entity ID (e.g. `0x000D0FF5`, `npc_guard_1`)
/// rather than a human display name or prose (e.g. `"Whiterun Guard #7057"`, `"Герда"`).
pub(crate) fn is_pure_game_entity_id(id: &str) -> bool {
    let s = id.trim();
    if s.is_empty() || s.contains(char::is_whitespace) || s.contains('#') {
        return false;
    }
    // Accept hex FormIDs (`0x...`) or pure ASCII identifier tokens (`[A-Za-z0-9_:-]+`),
    // rejecting zero/placeholder FormIDs like `0x00000000` or `0x0`.
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return !hex.is_empty()
            && hex.chars().all(|c| c.is_ascii_hexdigit())
            && !hex.chars().all(|c| c == '0');
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':'))
        && (s.contains('_') || s.chars().any(|c| c.is_ascii_digit()))
}

fn is_valid_step_actor_target(target: &str) -> bool {
    let s = target.trim();
    if s.eq_ignore_ascii_case("player") || s.starts_with('$') {
        return true;
    }
    is_pure_game_entity_id(s)
}

/// Strict PASM communication contract validator for `execute_action_pipeline` (`journal#1048`, `#1053`, `#1054`).
///
/// Rules:
/// 1. Every NPC-targeting step (`approach_actor`, `call_actor_over`, `talk_to_npc`, `transfer_item`,
///    `transfer_currency`, `attack_target`, `flee_from`) MUST use a pure game `entity_id` (e.g. `"0x000D0FF5"`),
///    `"player"`, or a blackboard variable (`"$referred_npc"`) — NEVER `"0x00000000"` or a display name.
/// 2. If `next_responsible` is provided and non-null, it MUST be a JSON object containing BOTH:
///    - `entity_type`: currently `"npc"`
///    - `entity_id`: a PURE game entity ID (e.g. `"0x000D0FF5"` — NEVER a display name or `"0x00000000"`).
/// 3. If `next_responsible` is null or omitted, the behavioral Action Graph terminates automatically
///    after this agent's segment completes (no `chain_complete` flag is exposed to agents).
///
/// Returns `Err(pasm_correction_instruction)` on violation so the orchestrator can return a
/// PASM self-correction prompt to the LLM agent.
/// M60-1 (journal#1069, #1070): Detects immediate `A -> B -> A` or repeated `(A -> B)` handoff
/// ping-pong loops on a shared multi-agent Action Graph (`root_plan_id`).
///
/// Allows a legitimate return handoff ONLY when the current segment actually completed a
/// mutating physical world action (`pickup_item`, `drop_item`, `transfer_item`,
/// `transfer_currency`, `attack_target`, `flee_from`) before reporting back.
pub fn is_handoff_ping_pong(
    prior_history: &[PriorGraphSegment],
    current_actor_id: &str,
    executed_nodes: &[ExecutedNodeTrace],
    proposed_next_actor_id: &str,
) -> bool {
    let cur = current_actor_id.trim();
    let next = proposed_next_actor_id.trim();
    if cur.is_empty() || next.is_empty() || cur.eq_ignore_ascii_case(next) {
        return true;
    }

    let performed_physical_mutation = executed_nodes.iter().any(|n| {
        n.ok && matches!(
            n.action_kind.as_str(),
            "pickup_item"
                | "drop_item"
                | "transfer_item"
                | "transfer_currency"
                | "attack_target"
                | "flee_from"
        )
    });
    if performed_physical_mutation {
        return false;
    }

    if let Some(prev) = prior_history.last()
        && prev.actor_id.trim().eq_ignore_ascii_case(next)
    {
        return true;
    }

    for win in prior_history.windows(2) {
        if win[0].actor_id.trim().eq_ignore_ascii_case(cur)
            && win[1].actor_id.trim().eq_ignore_ascii_case(next)
        {
            return true;
        }
    }

    false
}

pub fn validate_action_pipeline_handoff_contract(
    args: &serde_json::Value,
) -> Result<Option<HandoffTarget>, String> {
    let mut interacted_npc_ids: Vec<String> = Vec::new();
    let mut called_over_targets: Vec<String> = Vec::new();
    let mut talked_to_targets: Vec<String> = Vec::new();

    if let Some(steps) = args.get("steps").and_then(|v| v.as_array()) {
        for step in steps {
            let kind = step
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let needs_actor_target = matches!(
                kind.as_str(),
                "approach_actor"
                    | "call_actor_over"
                    | "talk_to_npc"
                    | "transfer_item"
                    | "transfer_currency"
                    | "attack_target"
                    | "flee_from"
            );
            if needs_actor_target
                && let Some(target) = step.get("target").and_then(|v| v.as_str())
            {
                if !is_valid_step_actor_target(target) {
                    return Err(format!(
                        "CONTRACT VIOLATION [PASM]: Step '{kind}' has invalid `target` '{target}'. NEVER use placeholder IDs like '0x00000000' or display names! Copy the exact hex `entity_id` (e.g. '0x000D0FF5') from `nearby_actors` and retry `execute_action_pipeline`."
                    ));
                }
                let t = target.trim();
                if is_pure_game_entity_id(t) {
                    if !interacted_npc_ids.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                        interacted_npc_ids.push(t.to_string());
                    }
                    if kind == "call_actor_over" {
                        called_over_targets.push(t.to_string());
                    } else if kind == "talk_to_npc" {
                        talked_to_targets.push(t.to_string());
                    }
                }
            }
            if kind == "report_to_authority"
                && let Some(auth) = step.get("authority").and_then(|v| v.as_str())
            {
                let a = auth.trim();
                if is_pure_game_entity_id(a)
                    && !interacted_npc_ids.iter().any(|x| x.eq_ignore_ascii_case(a))
                {
                    interacted_npc_ids.push(a.to_string());
                }
            }
        }
    }

    // `call_actor_over` only physically summons an NPC — it does NOT speak!
    // Require a `talk_to_npc` step targeting the summoned NPC so the order/message is actually delivered.
    for summoned in &called_over_targets {
        if !talked_to_targets
            .iter()
            .any(|t| t.eq_ignore_ascii_case(summoned))
        {
            return Err(format!(
                "CONTRACT VIOLATION [PASM]: Step `call_actor_over` for '{summoned}' only walks that NPC over — it does NOT speak to them! Add a `talk_to_npc` step targeting '{summoned}' right after `call_actor_over` (with `topic` and `question`) so you actually deliver your message/order aloud before handing off `next_responsible`. Retry `execute_action_pipeline` now."
            ));
        }
    }

    let Some(nr) = args.get("next_responsible") else {
        return Err(
            "CONTRACT VIOLATION [PASM]: Missing required field `next_responsible`. You MUST explicitly set `\"next_responsible\": {\"entity_type\": \"npc\", \"entity_id\": \"<pure hex ID like 0x000D0FF5>\"}` if another NPC must act/relay/verify next, OR `\"next_responsible\": null` if no further NPC needs to act (graph terminates automatically). Retry `execute_action_pipeline` now."
                .to_string(),
        );
    };
    if !nr.is_null() {
            let Some(obj) = nr.as_object() else {
                return Err(
                    "CONTRACT VIOLATION [PASM]: `next_responsible` MUST be a JSON object with BOTH required fields: {\"entity_type\": \"npc\", \"entity_id\": \"<pure game ID like 0x000D0FF5>\"}, or null/omitted to end the graph automatically. Retry `execute_action_pipeline` following this exact contract."
                        .to_string(),
                );
            };
            let entity_type_raw = obj
                .get("entity_type")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let entity_id_raw = obj
                .get("entity_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let (Some(et_raw), Some(eid)) = (entity_type_raw, entity_id_raw) else {
                return Err(
                    "CONTRACT VIOLATION [PASM]: `next_responsible` is missing required field(s). You MUST provide BOTH `entity_type` (\"npc\") AND `entity_id` (pure game ID like \"0x000D0FF5\", NOT a display name). Retry `execute_action_pipeline` following this exact contract."
                        .to_string(),
                );
            };
            let Some(entity_type) = HandoffEntityType::from_str_strict(et_raw) else {
                return Err(format!(
                    "CONTRACT VIOLATION [PASM]: Unsupported `next_responsible.entity_type` '{}'. Currently supported handoff `entity_type` is \"npc\". Retry `execute_action_pipeline` with {{\"entity_type\": \"npc\", \"entity_id\": \"{}\"}}.",
                    et_raw, eid
                ));
            };
            if entity_type != HandoffEntityType::Npc {
                return Err(format!(
                    "CONTRACT VIOLATION [PASM]: `next_responsible.entity_type` '{}' is not yet executable as a handoff target; currently only \"npc\" is supported. Retry `execute_action_pipeline` with {{\"entity_type\": \"npc\", \"entity_id\": \"<pure game ID like 0x000D0FF5>\"}}.",
                    entity_type.as_str()
                ));
            }
            if !is_pure_game_entity_id(eid) {
                return Err(format!(
                    "CONTRACT VIOLATION [PASM]: `next_responsible.entity_id` '{}' looks like a display name, NOT a pure game entity ID! NEVER pass names (like 'Whiterun Guard' or 'Герда'). Copy the exact hex `entity_id` (e.g. \"0x000D0FF5\") from `nearby_actors` returned by `plan_action` and retry `execute_action_pipeline`.",
                    eid
                ));
            }
            // INV-1 Epistemic Causality Guard (M60, journal#1079):
            // If this segment physically interacted with NPC(s) in `steps`, `next_responsible` MUST be
            // one of those interacted NPCs — never an uninvolved bystander 40m away who never heard the order!
            if !interacted_npc_ids.is_empty()
                && !interacted_npc_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(eid))
            {
                let expected = interacted_npc_ids.join(", ");
                return Err(format!(
                    "CONTRACT VIOLATION [PASM]: Epistemic causality violation (INV-1)! Your `steps` interacted with [{expected}], NOT '{eid}'. You can ONLY hand off `next_responsible` to an NPC you actually interacted with in `steps` (e.g. \"{first}\"), who will then decide their own next segment. Retry `execute_action_pipeline` with `next_responsible.entity_id` set to the exact NPC you interacted with.",
                    first = interacted_npc_ids[0]
                ));
            }
            let expected_artifact = sanitize_expected_artifact(
                obj.get("expected_artifact")
                    .or_else(|| obj.get("artifact_obligation")),
            );
            return Ok(Some(HandoffTarget {
                entity_type,
                entity_id: eid.to_string(),
                expected_artifact,
            }));
    }

    Ok(None)
}

fn is_hex_form_id(id: &str) -> bool {
    let s = id.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        !hex.is_empty()
            && hex.chars().all(|c| c.is_ascii_hexdigit())
            && !hex.chars().all(|c| c == '0')
    } else {
        false
    }
}

fn is_player_target_alias(id: &str) -> bool {
    let s = id.trim();
    s.eq_ignore_ascii_case("player")
        || s.eq_ignore_ascii_case("protagonist")
        || s.eq_ignore_ascii_case("игрок")
}

fn contains_id_ci(list: &[String], id: &str) -> bool {
    let needle = id.trim();
    list.iter().any(|k| k.trim().eq_ignore_ascii_case(needle))
}

fn validate_metadata_ref_ids_recursive(
    val: &serde_json::Value,
    known_item_ref_ids: &[String],
) -> Result<(), String> {
    match val {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if k == "crafted_artifacts" {
                    continue;
                }
                if (k == "ref_id" || k == "item_ref_id")
                    && let Some(raw) = v.as_str()
                {
                    let rid = raw.trim();
                    if !rid.is_empty() && !rid.starts_with('$') {
                        if !is_hex_form_id(rid) {
                            return Err(format!(
                                "CONTRACT VIOLATION [PASM]: Invalid placeholder `{k}` '{rid}' inside `metadata`! NEVER invent text slugs like 'throne_hall_cabbage'. Use ONLY real hex `0x...` `ref_id`s copied verbatim from `nearby_items` (or omit `ref_id` if unknown) and retry `execute_action_pipeline`."
                            ));
                        }
                        if !known_item_ref_ids.is_empty() && !contains_id_ci(known_item_ref_ids, rid) {
                            let sample: Vec<&str> =
                                known_item_ref_ids.iter().take(8).map(String::as_str).collect();
                            return Err(format!(
                                "CONTRACT VIOLATION [PASM]: Non-existent `{k}` '{rid}' inside `metadata` — no such item exists in the current scene! Valid nearby item `ref_id`s include: [{}]. Copy an exact `ref_id` from `nearby_items` and retry `execute_action_pipeline`.",
                                sample.join(", ")
                            ));
                        }
                    }
                } else {
                    validate_metadata_ref_ids_recursive(v, known_item_ref_ids)?;
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                validate_metadata_ref_ids_recursive(item, known_item_ref_ids)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// M64-1 (journal#1136, #1137): Strict PASM existence & format validator for all actor IDs,
/// item `item_ref_id`s, and recursive `metadata` `ref_id`s referenced by `execute_action_pipeline`.
///
/// - Unconditionally rejects non-hex placeholder slugs (e.g. `"throne_hall_cabbage"`, `"0x00000000"`)
///   in `approach_object`/`pickup_item` `item_ref_id` and in `metadata` `ref_id`/`item_ref_id`.
/// - When `known_actor_ids` is non-empty (live perception available), rejects any unknown actor ID
///   in `steps[*].target`, `report_to_authority.authority`, and `next_responsible.entity_id`.
/// - When `known_item_ref_ids` is non-empty (live perception has items), rejects any unknown item
///   `ref_id` in `steps[*].item_ref_id` and `metadata`.
pub fn validate_action_pipeline_known_ids(
    args: &serde_json::Value,
    known_actor_ids: &[String],
    known_item_ref_ids: &[String],
) -> Result<(), String> {
    if let Some(steps) = args.get("steps").and_then(|v| v.as_array()) {
        for step in steps {
            let kind = step
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();

            let needs_actor_target = matches!(
                kind.as_str(),
                "approach_actor"
                    | "call_actor_over"
                    | "talk_to_npc"
                    | "transfer_item"
                    | "transfer_currency"
                    | "attack_target"
                    | "flee_from"
            );
            if needs_actor_target
                && !known_actor_ids.is_empty()
                && let Some(target) = step.get("target").and_then(|v| v.as_str())
            {
                let t = target.trim();
                if !t.is_empty()
                    && !t.starts_with('$')
                    && !is_player_target_alias(t)
                    && !contains_id_ci(known_actor_ids, t)
                {
                    let sample: Vec<&str> =
                        known_actor_ids.iter().take(10).map(String::as_str).collect();
                    return Err(format!(
                        "CONTRACT VIOLATION [PASM]: Non-existent actor `target` '{t}' in step '{kind}'! No such NPC exists in your current perception. Valid actor IDs: [{}]. Copy an exact `entity_id` from `nearby_actors` and retry `execute_action_pipeline`.",
                        sample.join(", ")
                    ));
                }
            }

            if kind == "report_to_authority"
                && !known_actor_ids.is_empty()
                && let Some(auth) = step.get("authority").and_then(|v| v.as_str())
            {
                let a = auth.trim();
                if is_pure_game_entity_id(a) && !contains_id_ci(known_actor_ids, a) {
                    let sample: Vec<&str> =
                        known_actor_ids.iter().take(10).map(String::as_str).collect();
                    return Err(format!(
                        "CONTRACT VIOLATION [PASM]: Non-existent `authority` ID '{a}' in step 'report_to_authority'! Valid actor IDs: [{}]. Copy an exact `entity_id` from `nearby_actors` and retry `execute_action_pipeline`.",
                        sample.join(", ")
                    ));
                }
            }

            if matches!(kind.as_str(), "approach_object" | "pickup_item")
                && let Some(raw_ref) = step.get("item_ref_id").and_then(|v| v.as_str())
            {
                let rid = raw_ref.trim();
                if !rid.is_empty() && !rid.starts_with('$') {
                    if !is_hex_form_id(rid) {
                        return Err(format!(
                            "CONTRACT VIOLATION [PASM]: Invalid placeholder `item_ref_id` '{rid}' in step '{kind}'! NEVER invent text slugs like 'throne_hall_cabbage'. Copy a real hex `0x...` `ref_id` from `nearby_items`/`metadata` (or use `scan_nearby_items` + `$found_item_ref_id`) and retry `execute_action_pipeline`."
                        ));
                    }
                    if !known_item_ref_ids.is_empty() && !contains_id_ci(known_item_ref_ids, rid) {
                        let sample: Vec<&str> =
                            known_item_ref_ids.iter().take(8).map(String::as_str).collect();
                        return Err(format!(
                            "CONTRACT VIOLATION [PASM]: Non-existent `item_ref_id` '{rid}' in step '{kind}'! No such ground item exists in your current perception (it may already be picked up or hallucinated). Valid nearby item `ref_id`s include: [{}]. Copy an exact `ref_id` from `nearby_items`/`metadata` (or use `scan_nearby_items` + `$found_item_ref_id`) and retry `execute_action_pipeline`.",
                            sample.join(", ")
                        ));
                    }
                }
            }
        }
    }

    if !known_actor_ids.is_empty()
        && let Some(eid) = args
            .get("next_responsible")
            .and_then(|v| v.get("entity_id"))
            .and_then(|v| v.as_str())
    {
        let e = eid.trim();
        if !e.is_empty() && !contains_id_ci(known_actor_ids, e) {
            let sample: Vec<&str> = known_actor_ids.iter().take(10).map(String::as_str).collect();
            return Err(format!(
                "CONTRACT VIOLATION [PASM]: Non-existent `next_responsible.entity_id` '{e}'! No such NPC exists in your current perception. Valid actor IDs: [{}]. Copy an exact `entity_id` from `nearby_actors` and retry `execute_action_pipeline`.",
                sample.join(", ")
            ));
        }
    }

    if let Some(meta) = args.get("metadata")
        && !meta.is_null()
    {
        validate_metadata_ref_ids_recursive(meta, known_item_ref_ids)?;
    }

    Ok(())
}

/// Reasons an active NPC action pipeline can be preempted or aborted mid-execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptReason {
    CombatStarted,
    ActorDied,
    TargetUnavailable,
    NavmeshTimeout,
    PlayerPreempted,
}

/// Lifecycle state of an `ActionGraphPlan` execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ActionPlanStatus {
    Running,
    Completed,
    Paused,
    Aborted { reason: InterruptReason },
}

/// Result returned by a game adapter when executing one atomic `ActionNode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionStepResult {
    Ok {
        outcome: Option<DialogueOutcomeTag>,
        referred_npc: Option<String>,
        detail: String,
    },
    /// Extended success result carrying arbitrary key->value outputs to merge into the
    /// pipeline blackboard (e.g. `$found_item_ref_id`, `$found_item_name`, `$last_reply`).
    OkWithVars {
        outcome: Option<DialogueOutcomeTag>,
        referred_npc: Option<String>,
        vars: HashMap<String, String>,
        detail: String,
    },
    Failed {
        reason: String,
    },
    Interrupted(InterruptReason),
}

/// Audit trace of a single executed node inside an `ActionPlanExecutionRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutedNodeTrace {
    pub node_id: String,
    pub action_kind: String,
    pub ok: bool,
    pub outcome: Option<DialogueOutcomeTag>,
    pub detail: String,
}

/// Live or completed execution record of an `ActionGraphPlan` (exposed to dashboard / audit / SQLite).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionPlanExecutionRecord {
    pub plan_id: String,
    #[serde(default)]
    pub root_plan_id: Option<String>,
    pub actor_id: EntityId,
    pub trigger_summary: String,
    pub cascade_depth: u8,
    #[serde(default)]
    pub next_responsible: Option<HandoffTarget>,
    #[serde(default)]
    pub metadata: serde_json::Value,
    pub status: ActionPlanStatus,
    pub active_node_id: Option<String>,
    pub executed_nodes: Vec<ExecutedNodeTrace>,
    /// Persistent blackboard variables (`$referred_npc`, `$found_item_ref_id`, `$found_item_name`, etc.).
    pub bound_variables: HashMap<String, String>,
    /// Most recent `TalkToNpc` outcome (used by `ConditionExpr::OutcomeIs`).
    #[serde(default)]
    pub last_outcome: Option<DialogueOutcomeTag>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
}

/// Durable persisted snapshot of a running, paused, completed, or aborted Action Graph pipeline
/// (M59-2, journal#1033, #1038). Enables cross-restart recovery and live dashboard inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedActionPipeline {
    pub plan_id: String,
    pub actor_id: EntityId,
    pub location_id: String,
    pub commit_id: String,
    pub status_kind: String,
    pub plan: ActionGraphPlan,
    pub record: ActionPlanExecutionRecord,
    pub updated_at_ms: i64,
}

/// Game-agnostic durable persistence port for NPC Action Graph pipelines (P-1 Hexagonal Port).
pub trait ActionPipelineStorePort: Send + Sync {
    fn save_action_pipeline(
        &self,
        plan: &ActionGraphPlan,
        record: &ActionPlanExecutionRecord,
        location_id: &str,
        commit_id: &str,
    ) -> crate::error::DomainResult<()>;

    fn load_action_pipeline(
        &self,
        plan_id: &str,
    ) -> crate::error::DomainResult<Option<PersistedActionPipeline>>;

    fn list_action_pipelines(
        &self,
        limit: usize,
    ) -> crate::error::DomainResult<Vec<PersistedActionPipeline>>;

    fn list_resumable_pipelines(&self) -> crate::error::DomainResult<Vec<PersistedActionPipeline>>;

    fn prune_pipelines_for_commit(&self, active_commit_id: &str)
    -> crate::error::DomainResult<usize>;
}

/// Game-agnostic port bridging `ActionGraphRunner` to any game runtime (RPG, immersive sim,
/// headless sim, or unit-test mock).
#[async_trait]
pub trait ActionExecutionPort: Send + Sync {
    async fn check_interrupt(&self, actor_id: &str) -> Option<InterruptReason>;
    async fn execute_node(
        &self,
        actor_id: &str,
        node_id: &str,
        action: &ActionKind,
        vars: &HashMap<String, String>,
    ) -> ActionStepResult;
    /// Optional durable checkpoint hook invoked after every completed/failed node transition.
    async fn on_step_checkpoint(&self, _record: &ActionPlanExecutionRecord) {}
    /// Optional observability hook invoked whenever a `BranchCondition` node evaluates.
    async fn on_branch_evaluated(
        &self,
        _plan_id: &str,
        _node_id: &str,
        _result: bool,
        _next_node_id: &str,
    ) {
    }
    /// Optional observability hook invoked whenever a node writes variables to the blackboard.
    async fn on_blackboard_updated(
        &self,
        _plan_id: &str,
        _node_id: &str,
        _updated_vars: &HashMap<String, String>,
    ) {
    }
}

/// Deterministic, bounded DAG execution engine for NPC behavioral action pipelines.
#[derive(Debug, Clone)]
pub struct ActionGraphRunner {
    pub guardrails: ActionGraphGuardrails,
}

impl Default for ActionGraphRunner {
    fn default() -> Self {
        Self {
            guardrails: ActionGraphGuardrails::default(),
        }
    }
}

impl ActionGraphRunner {
    pub fn new(guardrails: ActionGraphGuardrails) -> Self {
        Self { guardrails }
    }

    /// Substitutes dynamic runtime variables (e.g. `$referred_npc`) into an `ActionKind`.
    pub fn resolve_action_vars(action: &ActionKind, vars: &HashMap<String, String>) -> ActionKind {
        let subst = |s: &str| -> String {
            let mut out = s.to_string();
            for (k, v) in vars {
                out = out.replace(k, v);
            }
            out
        };
        match action {
            ActionKind::ApproachActor {
                target,
                stop_distance_m,
                pace,
            } => ActionKind::ApproachActor {
                target: subst(target),
                stop_distance_m: *stop_distance_m,
                pace: *pace,
            },
            ActionKind::CallActorOver { target, pace } => ActionKind::CallActorOver {
                target: subst(target),
                pace: *pace,
            },
            ActionKind::TalkToNpc {
                target,
                topic,
                question,
                max_turns,
            } => ActionKind::TalkToNpc {
                target: subst(target),
                topic: subst(topic),
                question: subst(question),
                max_turns: *max_turns,
            },
            ActionKind::ConfrontPlayer { topic, tone, pace } => ActionKind::ConfrontPlayer {
                topic: subst(topic),
                tone: subst(tone),
                pace: *pace,
            },
            ActionKind::ReportToAuthority {
                authority,
                offender,
                summary,
            } => ActionKind::ReportToAuthority {
                authority: subst(authority),
                offender: subst(offender),
                summary: subst(summary),
            },
            ActionKind::FleeFrom {
                threat,
                distance_m,
                pace,
            } => ActionKind::FleeFrom {
                threat: subst(threat),
                distance_m: *distance_m,
                pace: *pace,
            },
            ActionKind::AttackTarget { target } => ActionKind::AttackTarget {
                target: subst(target),
            },
            ActionKind::SpeakAmbient { line } => ActionKind::SpeakAmbient { line: subst(line) },
            ActionKind::ScanNearbyItems { query, radius_m } => ActionKind::ScanNearbyItems {
                query: query.as_deref().map(subst),
                radius_m: *radius_m,
            },
            ActionKind::ApproachObject {
                item_ref_id,
                item_name,
                stop_distance_m,
                pace,
            } => ActionKind::ApproachObject {
                item_ref_id: subst(item_ref_id),
                item_name: subst(item_name),
                stop_distance_m: *stop_distance_m,
                pace: *pace,
            },
            ActionKind::PickupItem {
                item_ref_id,
                item_name,
            } => ActionKind::PickupItem {
                item_ref_id: subst(item_ref_id),
                item_name: subst(item_name),
            },
            ActionKind::DropItem { item_name, count } => ActionKind::DropItem {
                item_name: subst(item_name),
                count: *count,
            },
            ActionKind::TransferItem {
                target,
                item_name,
                count,
                direction,
            } => ActionKind::TransferItem {
                target: subst(target),
                item_name: subst(item_name),
                count: *count,
                direction: *direction,
            },
            ActionKind::OpenNpcInventory { mode } => ActionKind::OpenNpcInventory {
                mode: subst(mode),
            },
            ActionKind::CraftCustomItem {
                template_id,
                display_name,
                lore_description,
                triggers,
                effects,
                target_actor_id,
            } => ActionKind::CraftCustomItem {
                template_id: subst(template_id),
                display_name: subst(display_name),
                lore_description: subst(lore_description),
                triggers: triggers.clone(),
                effects: effects.clone(),
                target_actor_id: target_actor_id.as_deref().map(&subst),
            },
            ActionKind::TransferCurrency {
                target,
                amount,
                direction,
            } => ActionKind::TransferCurrency {
                target: subst(target),
                amount: *amount,
                direction: *direction,
            },
            ActionKind::BranchCondition {
                expr,
                on_true,
                on_false,
            } => ActionKind::BranchCondition {
                expr: expr.clone(),
                on_true: on_true.clone(),
                on_false: on_false.clone(),
            },
            ActionKind::WaitSeconds { seconds } => ActionKind::WaitSeconds { seconds: *seconds },
            ActionKind::RecruitCompanion { combat_ally } => ActionKind::RecruitCompanion {
                combat_ally: *combat_ally,
            },
            ActionKind::DismissCompanion => ActionKind::DismissCompanion,
        }
    }

    /// Validates and executes `plan` step-by-step via `port`, honoring interrupts,
    /// outcome-driven & logical branching, blackboard variable binding, and `on_fail` fallbacks.
    pub async fn execute(
        &self,
        plan: &ActionGraphPlan,
        port: &dyn ActionExecutionPort,
    ) -> Result<ActionPlanExecutionRecord, ActionGraphValidationError> {
        self.execute_from_checkpoint(plan, port, None).await
    }

    /// Validates and executes (or resumes from a persisted `ActionPlanExecutionRecord`) `plan`
    /// step-by-step via `port`, invoking `port.on_step_checkpoint` after every node transition.
    pub async fn execute_from_checkpoint(
        &self,
        plan: &ActionGraphPlan,
        port: &dyn ActionExecutionPort,
        checkpoint: Option<ActionPlanExecutionRecord>,
    ) -> Result<ActionPlanExecutionRecord, ActionGraphValidationError> {
        self.guardrails.validate_plan(plan)?;

        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let node_map: HashMap<&str, &ActionNode> =
            plan.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut record = checkpoint.unwrap_or_else(|| ActionPlanExecutionRecord {
            plan_id: plan.plan_id.clone(),
            root_plan_id: plan
                .root_plan_id
                .clone()
                .or_else(|| Some(plan.plan_id.clone())),
            actor_id: plan.actor_id.clone(),
            trigger_summary: plan.trigger_summary.clone(),
            cascade_depth: plan.cascade_depth,
            next_responsible: plan.next_responsible.clone(),
            metadata: plan.metadata.clone(),
            status: ActionPlanStatus::Running,
            active_node_id: Some(plan.entry_node_id.clone()),
            executed_nodes: Vec::new(),
            bound_variables: HashMap::new(),
            last_outcome: None,
            started_at_ms,
            finished_at_ms: None,
        });
        record.status = ActionPlanStatus::Running;

        let mut current_id = record
            .active_node_id
            .clone()
            .or_else(|| Some(plan.entry_node_id.clone()));
        let mut steps_guard = 0usize;

        while let Some(nid) = current_id {
            steps_guard += 1;
            if steps_guard > self.guardrails.max_nodes {
                break;
            }
            if let Some(reason) = port.check_interrupt(&plan.actor_id).await {
                record.status = ActionPlanStatus::Aborted { reason };
                record.active_node_id = Some(nid);
                port.on_step_checkpoint(&record).await;
                break;
            }
            let Some(node) = node_map.get(nid.as_str()) else {
                break;
            };
            record.active_node_id = Some(nid.clone());
            let resolved_action = Self::resolve_action_vars(&node.action, &record.bound_variables);
            let kind_label = action_kind_label(&resolved_action).to_string();

            // Logical branching nodes evaluate deterministically inside the runner
            if let ActionKind::BranchCondition {
                expr,
                on_true,
                on_false,
            } = &resolved_action
            {
                let passed = expr.evaluate(&record.bound_variables, record.last_outcome);
                let next_target = if passed {
                    on_true.clone()
                } else {
                    on_false.clone()
                };
                port.on_branch_evaluated(&plan.plan_id, &nid, passed, &next_target)
                    .await;
                record.executed_nodes.push(ExecutedNodeTrace {
                    node_id: nid,
                    action_kind: kind_label,
                    ok: true,
                    outcome: record.last_outcome,
                    detail: format!("condition={passed} -> {next_target}"),
                });
                current_id = if next_target.trim().is_empty() {
                    None
                } else {
                    Some(next_target)
                };
                record.active_node_id = current_id.clone();
                port.on_step_checkpoint(&record).await;
                continue;
            }

            let step_result = port
                .execute_node(&plan.actor_id, &nid, &resolved_action, &record.bound_variables)
                .await;

            match step_result {
                ActionStepResult::Ok {
                    outcome,
                    referred_npc,
                    detail,
                } => {
                    let mut updated = HashMap::new();
                    if let Some(tag) = outcome {
                        record.last_outcome = Some(tag);
                        updated.insert("$last_outcome".to_string(), format!("{tag:?}").to_lowercase());
                    }
                    if let Some(ref_name) = referred_npc.filter(|s| !s.trim().is_empty()) {
                        updated.insert("$referred_npc".to_string(), ref_name);
                    }
                    if !updated.is_empty() {
                        for (k, v) in &updated {
                            record.bound_variables.insert(k.clone(), v.clone());
                        }
                        port.on_blackboard_updated(&plan.plan_id, &nid, &updated)
                            .await;
                    }
                    record.executed_nodes.push(ExecutedNodeTrace {
                        node_id: nid,
                        action_kind: kind_label,
                        ok: true,
                        outcome,
                        detail,
                    });
                    current_id = outcome
                        .and_then(|tag| node.outcome_branches.get(&tag).cloned())
                        .or_else(|| node.on_ok.clone());
                    record.active_node_id = current_id.clone();
                    port.on_step_checkpoint(&record).await;
                }
                ActionStepResult::OkWithVars {
                    outcome,
                    referred_npc,
                    vars,
                    detail,
                } => {
                    let mut updated = HashMap::new();
                    if let Some(tag) = outcome {
                        record.last_outcome = Some(tag);
                        updated.insert("$last_outcome".to_string(), format!("{tag:?}").to_lowercase());
                    }
                    if let Some(ref_name) = referred_npc.filter(|s| !s.trim().is_empty()) {
                        updated.insert("$referred_npc".to_string(), ref_name);
                    }
                    for (k, v) in vars {
                        let key = if k.starts_with('$') {
                            k
                        } else {
                            format!("${k}")
                        };
                        updated.insert(key, v);
                    }
                    if !updated.is_empty() {
                        for (k, v) in &updated {
                            record.bound_variables.insert(k.clone(), v.clone());
                        }
                        port.on_blackboard_updated(&plan.plan_id, &nid, &updated)
                            .await;
                    }
                    record.executed_nodes.push(ExecutedNodeTrace {
                        node_id: nid,
                        action_kind: kind_label,
                        ok: true,
                        outcome,
                        detail,
                    });
                    current_id = outcome
                        .and_then(|tag| node.outcome_branches.get(&tag).cloned())
                        .or_else(|| node.on_ok.clone());
                    record.active_node_id = current_id.clone();
                    port.on_step_checkpoint(&record).await;
                }
                ActionStepResult::Failed { reason } => {
                    record.executed_nodes.push(ExecutedNodeTrace {
                        node_id: nid,
                        action_kind: kind_label,
                        ok: false,
                        outcome: None,
                        detail: reason,
                    });
                    current_id = node.on_fail.clone();
                    record.active_node_id = current_id.clone();
                    port.on_step_checkpoint(&record).await;
                }
                ActionStepResult::Interrupted(reason) => {
                    record.executed_nodes.push(ExecutedNodeTrace {
                        node_id: nid,
                        action_kind: kind_label,
                        ok: false,
                        outcome: None,
                        detail: format!("interrupted: {reason:?}"),
                    });
                    record.status = ActionPlanStatus::Aborted { reason };
                    port.on_step_checkpoint(&record).await;
                    break;
                }
            }
        }

        if matches!(record.status, ActionPlanStatus::Running) {
            record.status = ActionPlanStatus::Completed;
            record.active_node_id = None;
        }
        record.finished_at_ms = Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(started_at_ms),
        );
        port.on_step_checkpoint(&record).await;
        Ok(record)
    }
}

fn action_kind_label(action: &ActionKind) -> &'static str {
    match action {
        ActionKind::ApproachActor { .. } => "approach_actor",
        ActionKind::CallActorOver { .. } => "call_actor_over",
        ActionKind::TalkToNpc { .. } => "talk_to_npc",
        ActionKind::ConfrontPlayer { .. } => "confront_player",
        ActionKind::ReportToAuthority { .. } => "report_to_authority",
        ActionKind::FleeFrom { .. } => "flee_from",
        ActionKind::AttackTarget { .. } => "attack_target",
        ActionKind::SpeakAmbient { .. } => "speak_ambient",
        ActionKind::ScanNearbyItems { .. } => "scan_nearby_items",
        ActionKind::ApproachObject { .. } => "approach_object",
        ActionKind::PickupItem { .. } => "pickup_item",
        ActionKind::DropItem { .. } => "drop_item",
        ActionKind::TransferItem { .. } => "transfer_item",
        ActionKind::OpenNpcInventory { .. } => "open_npc_inventory",
        ActionKind::CraftCustomItem { .. } => "craft_custom_item",
        ActionKind::TransferCurrency { .. } => "transfer_currency",
        ActionKind::BranchCondition { .. } => "branch_condition",
        ActionKind::WaitSeconds { .. } => "wait_seconds",
        ActionKind::RecruitCompanion { .. } => "recruit_companion",
        ActionKind::DismissCompanion => "dismiss_companion",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn m51_1_action_graph_schema_guardrails_lowering_and_portability() {
        let guard = ActionGraphGuardrails::default();

        // 1. JSON roundtrip + auto-chaining + explicit outcome branches
        let plan = parse_action_graph_plan(
            "npc_housekeeper",
            &json!({
                "goal": "Check rumor with leader and confront player if false",
                "steps": [
                    {
                        "id": "walk_leader",
                        "kind": "approach_actor",
                        "target": "Commander",
                        "on_ok": "ask_leader"
                    },
                    {
                        "id": "ask_leader",
                        "kind": "talk_to_npc",
                        "target": "Commander",
                        "topic": "Dismissal rumor",
                        "question": "Did you actually dismiss me?",
                        "outcome_branches": {
                            "denied": "confront",
                            "referred_to": "walk_deputy"
                        }
                    },
                    {
                        "id": "confront",
                        "kind": "confront_player",
                        "topic": "Leader denied firing me",
                        "tone": "angry"
                    },
                    {
                        "id": "walk_deputy",
                        "kind": "approach_actor",
                        "target": "$referred_npc"
                    }
                ]
            }),
            0,
        )
        .expect("valid branching DAG plan");
        assert_eq!(plan.nodes.len(), 4);
        let serialized = serde_json::to_string(&plan).expect("serialize plan");
        let decoded: ActionGraphPlan = serde_json::from_str(&serialized).expect("deserialize plan");
        assert_eq!(decoded.entry_node_id, "walk_leader");
        assert_eq!(decoded.nodes.len(), 4);

        // 2. Reject cycles (A -> B -> A)
        let cyclic = ActionGraphPlan {
            plan_id: "cyc".into(),
            root_plan_id: None,
            actor_id: "npc_1".into(),
            trigger_summary: "loop".into(),
            cascade_depth: 0,
            next_responsible: None,
            chain_complete: true,
            prior_graph_history: Vec::new(),
            metadata: serde_json::Value::Null,
            obligation_status: None,
            obligation_reason: None,
            entry_node_id: "a".into(),
            nodes: vec![
                ActionNode {
                    id: "a".into(),
                    action: ActionKind::WaitSeconds { seconds: 1 },
                    on_ok: Some("b".into()),
                    on_fail: None,
                    outcome_branches: HashMap::new(),
                },
                ActionNode {
                    id: "b".into(),
                    action: ActionKind::WaitSeconds { seconds: 1 },
                    on_ok: Some("a".into()),
                    on_fail: None,
                    outcome_branches: HashMap::new(),
                },
            ],
        };
        assert!(matches!(
            guard.validate_plan(&cyclic),
            Err(ActionGraphValidationError::CycleDetected(_))
        ));

        // 3. Reject > max_nodes (DEFAULT_MAX_ACTION_GRAPH_NODES + 1 > DEFAULT_MAX_ACTION_GRAPH_NODES)
        let over_limit = DEFAULT_MAX_ACTION_GRAPH_NODES + 1;
        let too_big = ActionGraphPlan {
            plan_id: "big".into(),
            root_plan_id: None,
            actor_id: "npc_1".into(),
            trigger_summary: "oversized".into(),
            cascade_depth: 0,
            next_responsible: None,
            chain_complete: true,
            prior_graph_history: Vec::new(),
            metadata: serde_json::Value::Null,
            obligation_status: None,
            obligation_reason: None,
            entry_node_id: "n0".into(),
            nodes: (0..over_limit)
                .map(|i| ActionNode {
                    id: format!("n{i}"),
                    action: ActionKind::WaitSeconds { seconds: 1 },
                    on_ok: None,
                    on_fail: None,
                    outcome_branches: HashMap::new(),
                })
                .collect(),
        };
        assert!(matches!(
            guard.validate_plan(&too_big),
            Err(ActionGraphValidationError::TooManyNodes {
                actual,
                limit
            }) if actual == over_limit && limit == DEFAULT_MAX_ACTION_GRAPH_NODES
        ));

        // 4. Reject cascade_depth > max_cascade_depth (DEFAULT_MAX_CASCADE_DEPTH + 1)
        let mut deep = plan.clone();
        let over_depth = DEFAULT_MAX_CASCADE_DEPTH + 1;
        deep.cascade_depth = over_depth;
        assert!(matches!(
            guard.validate_plan(&deep),
            Err(ActionGraphValidationError::CascadeDepthExceeded {
                actual,
                limit
            }) if actual == over_depth && limit == DEFAULT_MAX_CASCADE_DEPTH
        ));

        // 5. Lowering verify_claim_with_npc -> valid 3-node ActionGraphPlan
        let vreq = SocialVerificationRequest {
            target_npc: "Commander".into(),
            claim_summary: "Player claimed I was fired".into(),
            question_to_ask: "Did you fire me?".into(),
        };
        let lowered = lower_social_verification_to_plan("npc_1", &vreq, 0);
        guard
            .validate_plan(&lowered)
            .expect("lowered verification plan must pass guardrails");
        assert_eq!(lowered.nodes.len(), 3);
        assert_eq!(
            lowered.nodes[1]
                .outcome_branches
                .get(&DialogueOutcomeTag::Denied)
                .map(String::as_str),
            Some("confront_player")
        );

        // 6. Strict game-agnostic portability check: zero "skyrim" references in module source/directives
        let directive_lower = crate::behavior_protocols::BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE
            .to_ascii_lowercase();
        let manual_lower = crate::behavior_protocols::ACTION_GRAPH_PASM_MANUAL.to_ascii_lowercase();
        assert!(!directive_lower.contains("skyrim"));
        assert!(!manual_lower.contains("skyrim"));
        assert!(directive_lower.contains("plan_action"));
        assert!(directive_lower.contains("execute_action_pipeline"));
        assert!(manual_lower.contains("next_responsible"));

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:action_graph_schema_verified",
                "text": "M51-1 verified: ActionGraphPlan DAG schema, cycle/budget/depth guardrails, verify_claim_with_npc lowering, and game-agnostic non-prescriptive BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE passed."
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

    struct ScriptedActionPort {
        steps: std::sync::Mutex<std::collections::VecDeque<ActionStepResult>>,
        interrupt_on_step: Option<(usize, InterruptReason)>,
        executed_targets: std::sync::Mutex<Vec<String>>,
        step_counter: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl ActionExecutionPort for ScriptedActionPort {
        async fn check_interrupt(&self, _actor_id: &str) -> Option<InterruptReason> {
            let idx = self.step_counter.load(std::sync::atomic::Ordering::SeqCst);
            if let Some((at, ref reason)) = self.interrupt_on_step
                && idx == at
            {
                return Some(reason.clone());
            }
            None
        }

        async fn execute_node(
            &self,
            _actor_id: &str,
            _node_id: &str,
            action: &ActionKind,
            _vars: &HashMap<String, String>,
        ) -> ActionStepResult {
            self.step_counter
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let target_label = match action {
                ActionKind::ApproachActor { target, .. }
                | ActionKind::CallActorOver { target, .. }
                | ActionKind::TalkToNpc { target, .. }
                | ActionKind::AttackTarget { target } => target.clone(),
                ActionKind::ConfrontPlayer { topic, .. } => format!("player:{topic}"),
                ActionKind::ReportToAuthority { authority, .. } => authority.clone(),
                ActionKind::FleeFrom { threat, .. } => threat.clone(),
                ActionKind::SpeakAmbient { line } => line.clone(),
                ActionKind::ScanNearbyItems { query, .. } => {
                    format!("scan:{}", query.as_deref().unwrap_or("*"))
                }
                ActionKind::ApproachObject { item_ref_id, .. } => format!("obj:{item_ref_id}"),
                ActionKind::PickupItem { item_ref_id, .. } => format!("pickup:{item_ref_id}"),
                ActionKind::DropItem { item_name, count } => format!("drop:{count}x{item_name}"),
                ActionKind::TransferItem {
                    target,
                    item_name,
                    count,
                    direction,
                } => format!("xfer_item:{direction:?}:{target}:{count}x{item_name}"),
                ActionKind::OpenNpcInventory { mode } => format!("open_inv:{mode}"),
                ActionKind::CraftCustomItem {
                    template_id,
                    display_name,
                    ..
                } => format!("craft_item:{template_id}:{display_name}"),
                ActionKind::TransferCurrency {
                    target,
                    amount,
                    direction,
                } => format!("xfer_gold:{direction:?}:{target}:{amount}"),
                ActionKind::BranchCondition { .. } => "branch_condition".to_string(),
                ActionKind::WaitSeconds { seconds } => format!("wait:{seconds}s"),
                ActionKind::RecruitCompanion { combat_ally } => {
                    format!("recruit_companion:ally={combat_ally}")
                }
                ActionKind::DismissCompanion => "dismiss_companion".to_string(),
            };
            self.executed_targets.lock().unwrap().push(target_label);
            self.steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: "ok".into(),
                })
        }
    }

    #[tokio::test]
    async fn m51_2_action_graph_runner_branching_referral_and_interrupts() {
        let runner = ActionGraphRunner::default();

        // 1. Multi-hop branching: Gerda -> Approach(Balgruuf) -> TalkToNpc(Balgruuf) -> Denied -> ConfrontPlayer
        let vreq = SocialVerificationRequest {
            target_npc: "Commander".into(),
            claim_summary: "Player claimed I was fired".into(),
            question_to_ask: "Did you fire me?".into(),
        };
        let plan1 = lower_social_verification_to_plan("npc_housekeeper", &vreq, 0);
        let port1 = ScriptedActionPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::from(vec![
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: "arrived".into(),
                },
                ActionStepResult::Ok {
                    outcome: Some(DialogueOutcomeTag::Denied),
                    referred_npc: None,
                    detail: "Commander denied firing".into(),
                },
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: "confronted player".into(),
                },
            ])),
            interrupt_on_step: None,
            executed_targets: std::sync::Mutex::new(vec![]),
            step_counter: std::sync::atomic::AtomicUsize::new(0),
        };
        let rec1 = runner.execute(&plan1, &port1).await.unwrap();
        assert_eq!(rec1.status, ActionPlanStatus::Completed);
        assert_eq!(rec1.executed_nodes.len(), 3);
        assert_eq!(rec1.executed_nodes[2].node_id, "confront_player");

        // 2. Referral chain: NPC-A -> TalkToNpc(NPC-B) -> ReferredTo("Steward") -> Approach("$referred_npc") -> TalkToNpc("$referred_npc")
        let plan2 = parse_action_graph_plan(
            "npc_a",
            &json!({
                "goal": "Follow referral chain",
                "steps": [
                    {
                        "id": "ask_b",
                        "kind": "talk_to_npc",
                        "target": "Leader",
                        "topic": "Paycheck",
                        "question": "Where is my pay?",
                        "outcome_branches": { "referred_to": "walk_c" }
                    },
                    {
                        "id": "walk_c",
                        "kind": "approach_actor",
                        "target": "$referred_npc",
                        "on_ok": "ask_c"
                    },
                    {
                        "id": "ask_c",
                        "kind": "talk_to_npc",
                        "target": "$referred_npc",
                        "topic": "Paycheck",
                        "question": "Leader sent me to you."
                    }
                ]
            }),
            0,
        )
        .unwrap();
        let port2 = ScriptedActionPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::from(vec![
                ActionStepResult::Ok {
                    outcome: Some(DialogueOutcomeTag::ReferredTo),
                    referred_npc: Some("Steward".into()),
                    detail: "Ask Steward".into(),
                },
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: "walked to Steward".into(),
                },
                ActionStepResult::Ok {
                    outcome: Some(DialogueOutcomeTag::Confirmed),
                    referred_npc: None,
                    detail: "Steward confirmed".into(),
                },
            ])),
            interrupt_on_step: None,
            executed_targets: std::sync::Mutex::new(vec![]),
            step_counter: std::sync::atomic::AtomicUsize::new(0),
        };
        let rec2 = runner.execute(&plan2, &port2).await.unwrap();
        assert_eq!(rec2.status, ActionPlanStatus::Completed);
        assert_eq!(
            rec2.bound_variables.get("$referred_npc").map(String::as_str),
            Some("Steward")
        );
        let targets2 = port2.executed_targets.lock().unwrap().clone();
        assert_eq!(targets2, vec!["Leader", "Steward", "Steward"]);

        // 3. Interrupt preemption (CombatStarted before step 2) aborts remaining nodes cleanly
        let port3 = ScriptedActionPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::from(vec![
                ActionStepResult::Ok {
                    outcome: None,
                    referred_npc: None,
                    detail: "started walking".into(),
                },
            ])),
            interrupt_on_step: Some((1, InterruptReason::CombatStarted)),
            executed_targets: std::sync::Mutex::new(vec![]),
            step_counter: std::sync::atomic::AtomicUsize::new(0),
        };
        let rec3 = runner.execute(&plan1, &port3).await.unwrap();
        assert_eq!(
            rec3.status,
            ActionPlanStatus::Aborted {
                reason: InterruptReason::CombatStarted
            }
        );
        assert_eq!(rec3.executed_nodes.len(), 1);

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:action_graph_runner_verified",
                "text": "M51-2 verified: ActionGraphRunner multi-hop branching (Denied -> ConfrontPlayer), dynamic $referred_npc referral chain (Leader -> Steward), and CombatStarted interrupt preemption passed."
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

    #[test]
    fn m52_1_movement_pace_and_protocol_portability() {
        assert!((MovementPace::Walk.to_walk_run_percent() - 0.45).abs() < 0.01);
        assert!((MovementPace::Run.to_walk_run_percent() - 1.0).abs() < 0.01);
        assert!(MovementPace::Sprint.is_urgent());
        assert!(!MovementPace::Run.is_urgent());

        let plan = parse_action_graph_plan(
            "npc_husband",
            &json!({
                "goal": "Run to check on wife giving birth",
                "steps": [
                    {
                        "id": "run_wife",
                        "kind": "approach_actor",
                        "target": "Wife",
                        "pace": "run"
                    },
                    {
                        "id": "call_healer",
                        "kind": "call_actor_over",
                        "target": "Healer",
                        "pace": "sprint"
                    }
                ]
            }),
            0,
        )
        .expect("parse movement pace pipeline");
        assert!(matches!(
            plan.nodes[0].action,
            ActionKind::ApproachActor { pace: MovementPace::Run, stop_distance_m, .. }
            if (stop_distance_m - 1.8).abs() < 0.01
        ));
        assert!(matches!(
            plan.nodes[1].action,
            ActionKind::CallActorOver { pace: MovementPace::Sprint, .. }
        ));

        let manual = crate::behavior_protocols::ACTION_GRAPH_PASM_MANUAL;
        assert!(manual.contains("pace"));
        assert!(!manual.to_ascii_lowercase().contains("skyrim"));

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:movement_pace_verified",
                "text": "M52-1 verified: MovementPace (Walk=0.45, Run=1.0, Sprint=1.0+urgent), stop_distance_m=1.8, and game-agnostic pace schema passed."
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

    #[test]
    fn parse_action_graph_normalizes_authority_alias_and_deduplicates_step_ids() {
        let plan = parse_action_graph_plan(
            "0x0001A67E",
            &json!({
                "goal": "Пойти к Ярлу для проверки приказа.",
                "steps": [
                    {
                        "id": "Hrongar",
                        "kind": "approach_actor",
                        "authority": "Ярл",
                        "line": "Пойдем к Ярлу."
                    },
                    {
                        "id": "Hrongar",
                        "kind": "talk_to_npc",
                        "authority": "Ярл",
                        "line": "Я пришел по поводу магического камня."
                    }
                ]
            }),
            0,
        )
        .expect("must normalize authority->target, line->question, and deduplicate ids");

        assert_eq!(plan.nodes.len(), 2);
        assert_ne!(plan.nodes[0].id, plan.nodes[1].id);
        assert_eq!(plan.nodes[0].on_ok.as_deref(), Some(plan.nodes[1].id.as_str()));
        assert!(matches!(
            &plan.nodes[0].action,
            ActionKind::ApproachActor { target, .. } if target == "Ярл"
        ));
        assert!(matches!(
            &plan.nodes[1].action,
            ActionKind::TalkToNpc { target, question, .. }
                if target == "Ярл" && question.contains("магического камня")
        ));
        let guard = ActionGraphGuardrails::default();
        guard
            .validate_plan(&plan)
            .expect("normalized plan must pass ActionGraphGuardrails");
    }

    #[test]
    fn parse_action_graph_auto_appends_talk_after_npc_approach() {
        let plan = parse_action_graph_plan(
            "0x0001A67E",
            &json!({
                "goal": "Пойти в тронный зал к Ярлу Балгруфу и подтвердить приказ о камне связи.",
                "steps": [
                    {
                        "id": "approach",
                        "kind": "approach_actor",
                        "pace": "walk",
                        "target": "Jarl Balgruuf the Greater"
                    }
                ]
            }),
            0,
        )
        .expect("must auto-append TalkToNpc after ApproachActor to another NPC");

        assert_eq!(plan.nodes.len(), 2);
        assert_eq!(plan.nodes[0].on_ok.as_deref(), Some("talk_after_approach"));
        assert!(matches!(
            &plan.nodes[1].action,
            ActionKind::TalkToNpc { target, topic, question, .. }
                if target == "Jarl Balgruuf the Greater"
                    && topic.contains("камне связи")
                    && question.contains("камне связи")
        ));
        let guard = ActionGraphGuardrails::default();
        guard
            .validate_plan(&plan)
            .expect("auto-appended plan must pass ActionGraphGuardrails");
    }

    #[test]
    fn parse_action_graph_rewrites_going_call_actor_over_to_approach_and_appends_talk() {
        let plan = parse_action_graph_plan(
            "0x0001A67E",
            &json!({
                "goal": "Проверить приказ у Ярла в тронном зале и подтвердить просьбу о камне связи.",
                "steps": [
                    {
                        "kind": "call_actor_over",
                        "line": "Иду к вам за подтверждением приказа выдать магический камень.",
                        "target": "Jarl Balgruuf the Greater"
                    }
                ]
            }),
            0,
        )
        .expect("must rewrite call_actor_over -> approach_actor and append TalkToNpc");

        assert_eq!(plan.nodes.len(), 2);
        assert!(matches!(
            &plan.nodes[0].action,
            ActionKind::ApproachActor { target, .. } if target == "Jarl Balgruuf the Greater"
        ));
        assert!(matches!(
            &plan.nodes[1].action,
            ActionKind::TalkToNpc { target, .. } if target == "Jarl Balgruuf the Greater"
        ));
    }

    #[tokio::test]
    async fn m59_1_composable_multi_npc_branching_blackboard_and_atomic_nodes() {
        struct ObservabilityMockPort {
            steps: std::sync::Mutex<std::collections::VecDeque<ActionStepResult>>,
            executed: std::sync::Mutex<Vec<String>>,
            branches: std::sync::Mutex<Vec<(String, bool, String)>>,
            blackboard_updates: std::sync::Mutex<Vec<(String, HashMap<String, String>)>>,
            checkpoints: std::sync::atomic::AtomicUsize,
        }

        #[async_trait]
        impl ActionExecutionPort for ObservabilityMockPort {
            async fn check_interrupt(&self, _actor_id: &str) -> Option<InterruptReason> {
                None
            }
            async fn execute_node(
                &self,
                _actor_id: &str,
                _node_id: &str,
                action: &ActionKind,
                _vars: &HashMap<String, String>,
            ) -> ActionStepResult {
                let label = match action {
                    ActionKind::ApproachActor { target, .. } => format!("approach:{target}"),
                    ActionKind::TalkToNpc { target, .. } => format!("talk:{target}"),
                    ActionKind::ScanNearbyItems { query, .. } => {
                        format!("scan:{}", query.as_deref().unwrap_or("*"))
                    }
                    ActionKind::ApproachObject { item_ref_id, .. } => format!("obj:{item_ref_id}"),
                    ActionKind::PickupItem { item_ref_id, .. } => format!("pickup:{item_ref_id}"),
                    ActionKind::DropItem { item_name, count } => {
                        format!("drop:{count}x{item_name}")
                    }
                    ActionKind::TransferItem {
                        target,
                        item_name,
                        direction,
                        ..
                    } => format!("xfer_item:{direction:?}:{target}:{item_name}"),
                    ActionKind::TransferCurrency {
                        target,
                        amount,
                        direction,
                    } => format!("xfer_gold:{direction:?}:{target}:{amount}"),
                    ActionKind::SpeakAmbient { line } => format!("speak:{line}"),
                    _ => action_kind_label(action).to_string(),
                };
                self.executed.lock().unwrap().push(label);
                self.steps
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(ActionStepResult::Ok {
                        outcome: None,
                        referred_npc: None,
                        detail: "ok".into(),
                    })
            }
            async fn on_step_checkpoint(&self, _record: &ActionPlanExecutionRecord) {
                self.checkpoints
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            async fn on_branch_evaluated(
                &self,
                _plan_id: &str,
                node_id: &str,
                result: bool,
                next_node_id: &str,
            ) {
                self.branches.lock().unwrap().push((
                    node_id.to_string(),
                    result,
                    next_node_id.to_string(),
                ));
            }
            async fn on_blackboard_updated(
                &self,
                _plan_id: &str,
                node_id: &str,
                updated_vars: &HashMap<String, String>,
            ) {
                self.blackboard_updates
                    .lock()
                    .unwrap()
                    .push((node_id.to_string(), updated_vars.clone()));
            }
        }

        // 1. Multi-NPC itinerary + ScanNearbyItems -> BranchCondition(And(VarExists, Not(OutcomeIs(Hostile)))) -> ApproachObject -> PickupItem -> SpeakAmbient
        let plan = parse_action_graph_plan(
            "npc_housekeeper",
            &json!({
                "goal": "Ask multiple residents about mess, scan for trash, pick it up if found",
                "steps": [
                    { "id": "walk_1", "kind": "approach_actor", "target": "Steward", "on_ok": "ask_1" },
                    { "id": "ask_1", "kind": "talk_to_npc", "target": "Steward", "topic": "Mess in hall", "question": "Have you seen any trash?", "on_ok": "walk_2" },
                    { "id": "walk_2", "kind": "approach_actor", "target": "Court Wizard", "on_ok": "ask_2" },
                    { "id": "ask_2", "kind": "talk_to_npc", "target": "Court Wizard", "topic": "Mess in hall", "question": "Any clutter near your table?", "on_ok": "scan_trash" },
                    { "id": "scan_trash", "kind": "scan_nearby_items", "query": "bucket", "radius_m": 15.0, "on_ok": "check_found" },
                    {
                        "id": "check_found",
                        "kind": "condition",
                        "expr": {
                            "op": "and",
                            "conditions": [
                                { "op": "var_exists", "key": "found_item_ref_id" },
                                { "op": "not", "condition": { "op": "outcome_is", "outcome": "hostile" } }
                            ]
                        },
                        "on_true": "walk_trash",
                        "on_false": "nothing_found"
                    },
                    { "id": "walk_trash", "kind": "approach_object", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name", "on_ok": "pick_trash" },
                    { "id": "pick_trash", "kind": "pickup_item", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name", "on_ok": "done_line" },
                    { "id": "done_line", "kind": "speak_ambient", "line": "Picked up $found_item_name!" },
                    { "id": "nothing_found", "kind": "speak_ambient", "line": "All clean here." }
                ]
            }),
            0,
        )
        .expect("10-node multi-NPC conditional plan must parse & validate");
        assert_eq!(plan.nodes.len(), 10);

        let mut scan_vars = HashMap::new();
        scan_vars.insert("found_item_ref_id".to_string(), "0xFF00ABCD".to_string());
        scan_vars.insert("found_item_name".to_string(), "Wooden Bucket".to_string());
        scan_vars.insert("found_item_count".to_string(), "1".to_string());

        let port = ObservabilityMockPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::from(vec![
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "arrived steward".into() },
                ActionStepResult::Ok { outcome: Some(DialogueOutcomeTag::Neutral), referred_npc: None, detail: "asked steward".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "arrived wizard".into() },
                ActionStepResult::Ok { outcome: Some(DialogueOutcomeTag::Confirmed), referred_npc: None, detail: "wizard saw bucket".into() },
                ActionStepResult::OkWithVars { outcome: None, referred_npc: None, vars: scan_vars, detail: "found Wooden Bucket".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "approached bucket".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "picked up bucket".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "spoke completion".into() },
            ])),
            executed: std::sync::Mutex::new(Vec::new()),
            branches: std::sync::Mutex::new(Vec::new()),
            blackboard_updates: std::sync::Mutex::new(Vec::new()),
            checkpoints: std::sync::atomic::AtomicUsize::new(0),
        };

        let runner = ActionGraphRunner::default();
        let rec = runner.execute(&plan, &port).await.expect("plan must run");
        assert_eq!(rec.status, ActionPlanStatus::Completed);
        assert_eq!(rec.last_outcome, Some(DialogueOutcomeTag::Confirmed));
        assert_eq!(
            rec.bound_variables.get("$found_item_ref_id").map(String::as_str),
            Some("0xFF00ABCD")
        );
        let executed = port.executed.lock().unwrap().clone();
        assert_eq!(
            executed,
            vec![
                "approach:Steward",
                "talk:Steward",
                "approach:Court Wizard",
                "talk:Court Wizard",
                "scan:bucket",
                "obj:0xFF00ABCD",
                "pickup:0xFF00ABCD",
                "speak:Picked up Wooden Bucket!",
            ]
        );
        let branches = port.branches.lock().unwrap().clone();
        assert_eq!(
            branches,
            vec![("check_found".to_string(), true, "walk_trash".to_string())]
        );
        assert!(port.checkpoints.load(std::sync::atomic::Ordering::SeqCst) >= 9);

        // 2. False branch routing when no item was found
        let port_false = ObservabilityMockPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::from(vec![
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "arrived".into() },
                ActionStepResult::Ok { outcome: Some(DialogueOutcomeTag::Neutral), referred_npc: None, detail: "asked".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "arrived".into() },
                ActionStepResult::Ok { outcome: Some(DialogueOutcomeTag::Neutral), referred_npc: None, detail: "asked".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "no items found".into() },
                ActionStepResult::Ok { outcome: None, referred_npc: None, detail: "spoke clean".into() },
            ])),
            executed: std::sync::Mutex::new(Vec::new()),
            branches: std::sync::Mutex::new(Vec::new()),
            blackboard_updates: std::sync::Mutex::new(Vec::new()),
            checkpoints: std::sync::atomic::AtomicUsize::new(0),
        };
        let rec_false = runner
            .execute(&plan, &port_false)
            .await
            .expect("false-branch plan must run");
        assert_eq!(rec_false.status, ActionPlanStatus::Completed);
        assert_eq!(
            port_false.executed.lock().unwrap().last().map(String::as_str),
            Some("speak:All clean here.")
        );
        assert_eq!(
            port_false.branches.lock().unwrap().as_slice(),
            &[("check_found".to_string(), false, "nothing_found".to_string())]
        );

        // 3. Cycle rejection through BranchCondition on_true/on_false edges
        let cyclic_branch = ActionGraphPlan {
            plan_id: "cyc_cond".into(),
            root_plan_id: None,
            actor_id: "npc_1".into(),
            trigger_summary: "loop".into(),
            cascade_depth: 0,
            next_responsible: None,
            chain_complete: true,
            prior_graph_history: Vec::new(),
            metadata: serde_json::Value::Null,
            obligation_status: None,
            obligation_reason: None,
            entry_node_id: "c1".into(),
            nodes: vec![
                ActionNode {
                    id: "c1".into(),
                    action: ActionKind::BranchCondition {
                        expr: ConditionExpr::VarExists { key: "x".into() },
                        on_true: "n2".into(),
                        on_false: "n2".into(),
                    },
                    on_ok: None,
                    on_fail: None,
                    outcome_branches: HashMap::new(),
                },
                ActionNode {
                    id: "n2".into(),
                    action: ActionKind::WaitSeconds { seconds: 1 },
                    on_ok: Some("c1".into()),
                    on_fail: None,
                    outcome_branches: HashMap::new(),
                },
            ],
        };
        assert!(matches!(
            ActionGraphGuardrails::default().validate_plan(&cyclic_branch),
            Err(ActionGraphValidationError::CycleDetected(_))
        ));

        // 4. DropItem, TransferItem, TransferCurrency alias normalization & execution
        let economy_plan = parse_action_graph_plan(
            "npc_merchant",
            &json!({
                "goal": "Drop broken bucket, hand over note, and pay helper 25 gold",
                "steps": [
                    { "id": "s1", "kind": "drop_item", "item_name": "Wooden Bucket", "count": 1 },
                    { "id": "s2", "kind": "give_item", "target": "Steward", "item_name": "Receipt", "count": 1 },
                    { "id": "s3", "kind": "pay_gold", "target": "Steward", "amount": 25 }
                ]
            }),
            0,
        )
        .expect("economy/item plan must parse & validate");
        let port_econ = ObservabilityMockPort {
            steps: std::sync::Mutex::new(std::collections::VecDeque::new()),
            executed: std::sync::Mutex::new(Vec::new()),
            branches: std::sync::Mutex::new(Vec::new()),
            blackboard_updates: std::sync::Mutex::new(Vec::new()),
            checkpoints: std::sync::atomic::AtomicUsize::new(0),
        };
        let rec_econ = runner
            .execute(&economy_plan, &port_econ)
            .await
            .expect("economy plan must execute");
        assert_eq!(rec_econ.status, ActionPlanStatus::Completed);
        assert_eq!(
            *port_econ.executed.lock().unwrap(),
            vec![
                "drop:1xWooden Bucket",
                "xfer_item:Give:Steward:Receipt",
                "xfer_gold:Give:Steward:25",
            ]
        );

        // Emit planned Debug Pipeline callbacks if MULTITOOL_CALLBACK_URL is set
        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            for (label, text) in [
                (
                    "action_graph:blackboard_updated",
                    "M59-1 verified: ScanNearbyItems bound $found_item_ref_id=0xFF00ABCD and $found_item_name=Wooden Bucket into pipeline blackboard.",
                ),
                (
                    "action_graph:branch_evaluated",
                    "M59-1 verified: BranchCondition(And(VarExists, Not(OutcomeIs(Hostile)))) routed true->walk_trash and false->nothing_found; cycle through branch edges rejected.",
                ),
            ] {
                let payload = json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": label,
                    "text": text,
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
    }

    #[test]
    fn test_multi_agent_typed_handoff_contract_validation() {
        // 1. Valid typed handoff passes and parses into ActionGraphPlan.next_responsible
        let valid = json!({
            "goal": "Tell steward to instruct cleaner",
            "steps": [
                { "kind": "approach_actor", "target": "0x0001A67D", "pace": "walk" },
                { "kind": "talk_to_npc", "target": "0x0001A67D", "question": "Tell Gerda to clean up." }
            ],
            "next_responsible": {
                "entity_type": "npc",
                "entity_id": "0x0001A67D"
            }
        });
        let target = validate_action_pipeline_handoff_contract(&valid)
            .expect("valid typed handoff must pass")
            .expect("must return Some(HandoffTarget)");
        assert_eq!(target.entity_type, HandoffEntityType::Npc);
        assert_eq!(target.entity_id, "0x0001A67D");

        let plan = parse_action_graph_plan("0x0001A677", &valid, 0).expect("plan parses");
        assert_eq!(plan.next_responsible, Some(target));
        assert!(!plan.chain_complete);

        // 2. Missing entity_type fails with PASM contract error
        let missing_type = json!({
            "goal": "Tell steward",
            "steps": [{ "kind": "talk_to_npc", "target": "0x0001A67D", "question": "Clean." }],
            "next_responsible": { "entity_id": "0x0001A67D" }
        });
        let err = validate_action_pipeline_handoff_contract(&missing_type).unwrap_err();
        assert!(err.contains("CONTRACT VIOLATION [PASM]"));
        assert!(err.contains("entity_type"));

        // 3. Missing entity_id fails with PASM contract error
        let missing_id = json!({
            "goal": "Tell steward",
            "steps": [{ "kind": "talk_to_npc", "target": "0x0001A67D", "question": "Clean." }],
            "next_responsible": { "entity_type": "npc" }
        });
        let err = validate_action_pipeline_handoff_contract(&missing_id).unwrap_err();
        assert!(err.contains("CONTRACT VIOLATION [PASM]"));
        assert!(err.contains("entity_id"));

        // 4. Display name instead of pure game entity ID fails with PASM contract error (journal#1053)
        let display_name = json!({
            "goal": "Tell guard",
            "steps": [{ "kind": "talk_to_npc", "target": "0x000D0FF5", "question": "Clean." }],
            "next_responsible": { "entity_type": "npc", "entity_id": "Whiterun Guard #7057" }
        });
        let err = validate_action_pipeline_handoff_contract(&display_name).unwrap_err();
        assert!(err.contains("CONTRACT VIOLATION [PASM]"));
        assert!(err.contains("pure game entity ID"));

        // 5. Absent or null `next_responsible` passes and automatically terminates the graph (journal#1054)
        let terminal = json!({
            "goal": "Verify room clean and thank cleaner",
            "steps": [
                { "kind": "scan_nearby_items", "radius_m": 15 },
                { "kind": "talk_to_npc", "target": "0x000D16E1", "question": "Good job." }
            ],
            "next_responsible": null
        });
        assert_eq!(
            validate_action_pipeline_handoff_contract(&terminal).expect("terminal chain passes"),
            None
        );
        let terminal_plan = parse_action_graph_plan("0x0001A677", &terminal, 0).expect("parses");
        assert!(terminal_plan.chain_complete);
        assert!(terminal_plan.next_responsible.is_none());
    }

    #[test]
    fn m60_1_anti_ping_pong_and_invalid_step_diagnostics() {
        let history = vec![
            PriorGraphSegment {
                plan_id: "p0".into(),
                actor_id: "0x0001A677".into(),
                actor_name: "Balgruuf".into(),
                trigger_summary: "Order guard".into(),
                executed_steps: vec!["talk_to_npc(ok)".into()],
                spoken_summary: None,
            },
            PriorGraphSegment {
                plan_id: "p1".into(),
                actor_id: "0x00037057".into(),
                actor_name: "Guard".into(),
                trigger_summary: "Tell Gerda".into(),
                executed_steps: vec!["talk_to_npc(ok)".into()],
                spoken_summary: None,
            },
        ];
        let talk_only = vec![ExecutedNodeTrace {
            node_id: "s1".into(),
            action_kind: "talk_to_npc".into(),
            ok: true,
            outcome: Some(DialogueOutcomeTag::Neutral),
            detail: "reported".into(),
        }];
        // Gerda bouncing straight back to Guard with no physical mutation is ping-pong
        assert!(is_handoff_ping_pong(
            &history,
            "0x000C247E",
            &talk_only,
            "0x00037057"
        ));
        // Gerda handing off to a new third NPC is allowed
        assert!(!is_handoff_ping_pong(
            &history,
            "0x000C247E",
            &talk_only,
            "0x000D16DD"
        ));
        // Gerda returning to Guard AFTER actually picking up an item is allowed
        let with_pickup = vec![
            ExecutedNodeTrace {
                node_id: "s1".into(),
                action_kind: "pickup_item".into(),
                ok: true,
                outcome: None,
                detail: "picked up basket".into(),
            },
            talk_only[0].clone(),
        ];
        assert!(!is_handoff_ping_pong(
            &history,
            "0x000C247E",
            &with_pickup,
            "0x00037057"
        ));

        // Invalid branch_condition reports InvalidStep with helpful hint instead of EmptyPlan
        let bad_branch = json!({
            "goal": "Clean hall",
            "steps": [
                { "kind": "scan_nearby_items", "radius_m": 15 },
                { "kind": "branch_condition", "expr": { "op": "outcome_is", "outcome": "true" } }
            ]
        });
        let err = parse_action_graph_plan("0x000C247E", &bad_branch, 1).unwrap_err();
        assert!(matches!(err, ActionGraphValidationError::InvalidStep { index: 2, .. }));
        assert!(err.to_string().contains("branch_condition"));

        // M60 (journal#1079): Epistemic causality guard rejects handing off to uninvolved bystander
        let bad_handoff = json!({
            "goal": "Order guard to tell Gerda",
            "steps": [
                { "kind": "talk_to_npc", "target": "0x000D0FF5", "question": "Tell Gerda to clean." }
            ],
            "next_responsible": { "entity_type": "npc", "entity_id": "0x000D16DD" }
        });
        let err = validate_action_pipeline_handoff_contract(&bad_handoff).unwrap_err();
        assert!(err.contains("INV-1"));
        assert!(err.contains("0x000D0FF5"));

        // M60 (journal#1079): call_actor_over without talk_to_npc is rejected
        let call_without_talk = json!({
            "goal": "Summon guard",
            "steps": [
                { "kind": "call_actor_over", "target": "0x000D0FF5", "pace": "walk" }
            ],
            "next_responsible": { "entity_type": "npc", "entity_id": "0x000D0FF5" }
        });
        let err = validate_action_pipeline_handoff_contract(&call_without_talk).unwrap_err();
        assert!(err.contains("call_actor_over"));
        assert!(err.contains("talk_to_npc"));

        // M60: Sequential steps before/after `branch_condition` MUST still auto-chain `on_ok`
        let mixed_branch_plan = json!({
            "goal": "Clean hall items",
            "steps": [
                { "id": "s1", "kind": "scan_nearby_items", "radius_m": 15 },
                {
                    "id": "s2",
                    "kind": "branch_condition",
                    "expr": { "op": "var_exists", "key": "found_item_ref_id" },
                    "on_true": "s3",
                    "on_false": "s5"
                },
                { "id": "s3", "kind": "approach_object", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" },
                { "id": "s4", "kind": "pickup_item", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" },
                { "id": "s5", "kind": "talk_to_npc", "target": "0x000D0FF5", "question": "All clean." }
            ]
        });
        let parsed = parse_action_graph_plan("0x000C247E", &mixed_branch_plan, 2).expect("parses");
        assert_eq!(parsed.nodes[0].on_ok.as_deref(), Some("s2"));
        assert_eq!(parsed.nodes[1].on_ok, None); // branch_condition uses on_true/on_false
        assert_eq!(parsed.nodes[2].on_ok.as_deref(), Some("s4"));
        assert_eq!(parsed.nodes[3].on_ok.as_deref(), Some("s5"));
        assert_eq!(parsed.nodes[4].on_ok, None);

        // Regression (Gerda plan_c8df5ea184): partial explicit `on_ok` on one step MUST NOT break
        // sequential fallthrough for unreferenced neighbor steps (step_1 -> step_2 -> step_3 -> pickup_trash -> step_5).
        let partial_explicit_plan = json!({
            "goal": "Clean hall items with partial explicit on_ok",
            "steps": [
                { "id": "step_1", "kind": "approach_actor", "target": "0x000D0FF4" },
                { "id": "step_2", "kind": "talk_to_npc", "target": "0x000D0FF4", "question": "Heading to hall." },
                { "id": "step_3", "kind": "scan_nearby_items", "radius_m": 10, "on_ok": "pickup_trash" },
                { "id": "pickup_trash", "kind": "approach_object", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" },
                { "id": "step_5", "kind": "pickup_item", "item_ref_id": "$found_item_ref_id", "item_name": "$found_item_name" }
            ]
        });
        let parsed2 = parse_action_graph_plan("0x000C247E", &partial_explicit_plan, 2).expect("parses");
        assert_eq!(parsed2.nodes[0].on_ok.as_deref(), Some("step_2"));
        assert_eq!(parsed2.nodes[1].on_ok.as_deref(), Some("step_3"));
        assert_eq!(parsed2.nodes[2].on_ok.as_deref(), Some("pickup_trash"));
        assert_eq!(parsed2.nodes[3].on_ok.as_deref(), Some("step_5"));
        assert_eq!(parsed2.nodes[4].on_ok, None);
    }

    #[test]
    fn m66_1_expected_artifact_parsing_and_crafted_metadata_writeback() {
        let args = json!({
            "goal": "Ask court wizard to consider crafting a remote communication staff",
            "steps": [
                { "id": "s1", "kind": "approach_actor", "target": "0x00013BBB" },
                { "id": "s2", "kind": "talk_to_npc", "target": "0x00013BBB", "topic": "staff", "question": "Craft a communication staff for our guest." }
            ],
            "next_responsible": {
                "entity_type": "npc",
                "entity_id": "0x00013BBB",
                "expected_artifact": {
                    "purpose": "remote communication link",
                    "recipient": "player",
                    "non_hostile": true
                }
            }
        });
        let plan = parse_action_graph_plan("0x0001A677", &args, 0).expect("valid plan");
        let nr = plan.next_responsible.expect("next_responsible parsed");
        assert_eq!(nr.entity_id, "0x00013BBB");
        let ea = nr.expected_artifact.expect("expected_artifact parsed");
        assert_eq!(ea["purpose"], "remote communication link");
        assert_eq!(ea["non_hostile"], true);

        // Alias `artifact_obligation` also parses cleanly
        let alias_args = json!({
            "goal": "Commission blacksmith blade",
            "steps": [
                { "id": "s1", "kind": "talk_to_npc", "target": "0x0001A683", "topic": "blade", "question": "Can you forge a fine steel blade?" }
            ],
            "next_responsible": {
                "entity_type": "npc",
                "entity_id": "0x0001A683",
                "artifact_obligation": { "item": "fine steel sword", "budget_gold": 500 }
            }
        });
        let alias_plan = parse_action_graph_plan("0x0001A677", &alias_args, 0).expect("alias parses");
        assert_eq!(
            alias_plan.next_responsible.unwrap().expected_artifact.unwrap()["budget_gold"],
            500
        );

        // Explicit refusal/deferral fields parse cleanly
        let declined_args = json!({
            "goal": "Decline absurd weapon request",
            "obligation_status": "refused",
            "obligation_reason": "Impossible by lore and outside my craft.",
            "next_responsible": null,
            "steps": [
                { "id": "s1", "kind": "speak_ambient", "line": "I cannot forge such nonsense." }
            ]
        });
        let declined_plan = parse_action_graph_plan("0x00013BBB", &declined_args, 1).expect("declined parses");
        assert_eq!(declined_plan.obligation_status.as_deref(), Some("refused"));
        assert_eq!(
            declined_plan.obligation_reason.as_deref(),
            Some("Impossible by lore and outside my craft.")
        );

        // Auto-writeback into metadata.crafted_artifacts + owner update + known-ID validation exemption
        let mut meta = json!({ "note": "throne hall request" });
        let inst = crate::artifacts::ArtifactInstance {
            artifact_id: "art_deadbeef".into(),
            template_id: "staff_arcane_link".into(),
            display_name: "Staff of Whispering Winds".into(),
            lore_description: "Allows remote conversation with a bound target.".into(),
            creator_actor_id: "0x00013BBB".into(),
            owner_actor_id: "0x00013BBB".into(),
            linked_actor_id: Some("0x0001A677".into()),
            triggers: vec![crate::artifacts::ArtifactTriggerKind::OnHoldCastMic],
            effects: vec![],
            non_hostile: true,
            charges_remaining: Some(10),
            created_at_ms: 1000,
        };
        append_crafted_artifact_to_metadata(&mut meta, &inst);
        assert_eq!(meta["crafted_artifacts"][0]["artifact_id"], "art_deadbeef");
        assert_eq!(meta["crafted_artifacts"][0]["owner_actor_id"], "0x00013BBB");

        assert!(update_crafted_artifact_owner_in_metadata(&mut meta, "art_deadbeef", "player"));
        assert_eq!(meta["crafted_artifacts"][0]["owner_actor_id"], "player");

        // validate_action_pipeline_known_ids must allow crafted_artifacts metadata
        let check_args = json!({
            "goal": "Deliver crafted artifact",
            "next_responsible": null,
            "metadata": meta,
            "steps": [
                { "id": "s1", "kind": "speak_ambient", "line": "Here it is." }
            ]
        });
        assert!(validate_action_pipeline_known_ids(&check_args, &["0x00013BBB".into()], &["0xFF000111".into()]).is_ok());

        // Oversized expected_artifact is bounded gracefully
        let huge = json!({ "a": "x".repeat(MAX_EXPECTED_ARTIFACT_BYTES + 400), "keep": "ok" });
        let sanitized = sanitize_expected_artifact(Some(&huge)).expect("keeps fitting keys");
        assert_eq!(sanitized["keep"], "ok");
        assert!(sanitized.get("a").is_none());
    }
}
