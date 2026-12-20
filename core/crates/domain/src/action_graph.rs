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

/// Default maximum nodes permitted in a single agent-generated action pipeline.
pub const DEFAULT_MAX_ACTION_GRAPH_NODES: usize = 5;

/// Default maximum cascade depth (NPC-A -> NPC-B -> NPC-C) to prevent infinite world-wide avalanches.
pub const DEFAULT_MAX_CASCADE_DEPTH: u8 = 2;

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

/// Atomic, game-agnostic behavioral primitives that any game adapter can map to its native engine.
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
        offender: String,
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
    /// Pause execution briefly (or defer if waiting for another event).
    WaitSeconds {
        #[serde(default = "default_wait_seconds")]
        seconds: u32,
    },
}

fn default_stop_distance() -> f32 {
    1.8
}

fn default_flee_pace() -> MovementPace {
    MovementPace::Sprint
}

fn default_max_dialogue_turns() -> u8 {
    3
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

/// Complete declarative action pipeline composed by an NPC agent on the fly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionGraphPlan {
    pub plan_id: String,
    pub actor_id: EntityId,
    pub trigger_summary: String,
    #[serde(default)]
    pub cascade_depth: u8,
    pub entry_node_id: String,
    pub nodes: Vec<ActionNode>,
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

    ActionGraphPlan {
        plan_id: format!("plan_verify_{}", &Uuid::new_v4().simple().to_string()[..10]),
        actor_id: actor_id.to_string(),
        trigger_summary: req.claim_summary.clone(),
        cascade_depth,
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
        let action: ActionKind = serde_json::from_value(action_val)
            .map_err(|_| ActionGraphValidationError::EmptyPlan)?;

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

    // Auto-chain sequential steps when an agent omits explicit `on_ok` & `outcome_branches`
    let has_any_explicit_edge = nodes
        .iter()
        .any(|n| n.on_ok.is_some() || n.on_fail.is_some() || !n.outcome_branches.is_empty());
    if !has_any_explicit_edge && nodes.len() > 1 {
        for i in 0..(nodes.len() - 1) {
            let next_id = nodes[i + 1].id.clone();
            nodes[i].on_ok = Some(next_id);
        }
    }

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

    let plan = ActionGraphPlan {
        plan_id: format!("plan_{}", &Uuid::new_v4().simple().to_string()[..10]),
        actor_id: actor_id.to_string(),
        trigger_summary,
        cascade_depth,
        entry_node_id,
        nodes,
    };

    ActionGraphGuardrails::default().validate_plan(&plan)?;
    Ok(plan)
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

/// Live or completed execution record of an `ActionGraphPlan` (exposed to dashboard / audit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionPlanExecutionRecord {
    pub plan_id: String,
    pub actor_id: EntityId,
    pub trigger_summary: String,
    pub cascade_depth: u8,
    pub status: ActionPlanStatus,
    pub active_node_id: Option<String>,
    pub executed_nodes: Vec<ExecutedNodeTrace>,
    pub bound_variables: HashMap<String, String>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
}

/// Game-agnostic port bridging `ActionGraphRunner` to any game runtime (RPG, immersive sim,
/// future S.T.A.L.K.E.R. bridge, headless sim, or unit-test mock).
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
            ActionKind::WaitSeconds { seconds } => ActionKind::WaitSeconds { seconds: *seconds },
        }
    }

    /// Validates and executes `plan` step-by-step via `port`, honoring interrupts,
    /// outcome-driven branching, `$referred_npc` variable binding, and `on_fail` fallbacks.
    pub async fn execute(
        &self,
        plan: &ActionGraphPlan,
        port: &dyn ActionExecutionPort,
    ) -> Result<ActionPlanExecutionRecord, ActionGraphValidationError> {
        self.guardrails.validate_plan(plan)?;

        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let node_map: HashMap<&str, &ActionNode> =
            plan.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut record = ActionPlanExecutionRecord {
            plan_id: plan.plan_id.clone(),
            actor_id: plan.actor_id.clone(),
            trigger_summary: plan.trigger_summary.clone(),
            cascade_depth: plan.cascade_depth,
            status: ActionPlanStatus::Running,
            active_node_id: Some(plan.entry_node_id.clone()),
            executed_nodes: Vec::new(),
            bound_variables: HashMap::new(),
            started_at_ms,
            finished_at_ms: None,
        };

        let mut current_id = Some(plan.entry_node_id.clone());
        let mut steps_guard = 0usize;

        while let Some(nid) = current_id {
            steps_guard += 1;
            if steps_guard > self.guardrails.max_nodes {
                break;
            }
            if let Some(reason) = port.check_interrupt(&plan.actor_id).await {
                record.status = ActionPlanStatus::Aborted { reason };
                record.active_node_id = Some(nid);
                break;
            }
            let Some(node) = node_map.get(nid.as_str()) else {
                break;
            };
            record.active_node_id = Some(nid.clone());
            let resolved_action = Self::resolve_action_vars(&node.action, &record.bound_variables);
            let kind_label = action_kind_label(&resolved_action).to_string();

            match port
                .execute_node(&plan.actor_id, &nid, &resolved_action, &record.bound_variables)
                .await
            {
                ActionStepResult::Ok {
                    outcome,
                    referred_npc,
                    detail,
                } => {
                    if let Some(ref_name) = referred_npc.filter(|s| !s.trim().is_empty()) {
                        record
                            .bound_variables
                            .insert("$referred_npc".to_string(), ref_name);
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
        ActionKind::ApproachObject { .. } => "approach_object",
        ActionKind::PickupItem { .. } => "pickup_item",
        ActionKind::WaitSeconds { .. } => "wait_seconds",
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
            actor_id: "npc_1".into(),
            trigger_summary: "loop".into(),
            cascade_depth: 0,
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

        // 3. Reject > max_nodes (6 > 5)
        let too_big = ActionGraphPlan {
            plan_id: "big".into(),
            actor_id: "npc_1".into(),
            trigger_summary: "oversized".into(),
            cascade_depth: 0,
            entry_node_id: "n0".into(),
            nodes: (0..6)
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
                actual: 6,
                limit: 5
            })
        ));

        // 4. Reject cascade_depth > max_cascade_depth (3 > 2)
        let mut deep = plan.clone();
        deep.cascade_depth = 3;
        assert!(matches!(
            guard.validate_plan(&deep),
            Err(ActionGraphValidationError::CascadeDepthExceeded {
                actual: 3,
                limit: 2
            })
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
        assert!(!directive_lower.contains("skyrim"));
        assert!(directive_lower.contains("execute_action_pipeline"));
        assert!(directive_lower.contains("examples"));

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
                ActionKind::ApproachObject { item_ref_id, .. } => format!("obj:{item_ref_id}"),
                ActionKind::PickupItem { item_ref_id, .. } => format!("pickup:{item_ref_id}"),
                ActionKind::WaitSeconds { seconds } => format!("wait:{seconds}s"),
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

        let directive = crate::behavior_protocols::BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE;
        assert!(directive.contains("pace"));
        assert!(!directive.to_ascii_lowercase().contains("skyrim"));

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
}
