//! Standalone Game-Agnostic NPC Behavioral Primitives Layer (M50-4 / M51-1, journal#891, #893, #906).
//!
//! Deliberately decoupled from BOTH the Knowledge Graph (`KnowledgeGraphPort`) and
//! game-specific adapters (portable across RPGs, immersive sims, and future worlds).
//!
//! The Knowledge Graph stores pure epistemic memory & provenance (`INV-1`).
//! This module defines reusable behavioral primitives and a non-prescriptive protocol
//! describing how NPC-controlling agents may optionally compose multi-step action pipelines:
//! - `BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE` (non-prescriptive examples, zero forced scripts)
//! - `execute_action_pipeline` & `scan_nearby_actors` universal MCP tools
//! - `verify_claim_with_npc` backward-compatible macro (lowers into `ActionGraphPlan`)

use crate::model::{CommitId, EntityId};
use crate::ports::{ToolCall, ToolDefinition, ToolKind};
use crate::protocol::GameCommand;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Universal game-agnostic MCP tool for composing and executing a bounded multi-step
/// NPC action pipeline (DAG of physical, social, and world primitives).
pub const TOOL_EXECUTE_ACTION_PIPELINE: &str = "execute_action_pipeline";

/// Universal game-agnostic query tool returning currently nearby living actors,
/// their distances, and basic status so an agent can plan interactions accurately.
pub const TOOL_SCAN_NEARBY_ACTORS: &str = "scan_nearby_actors";

/// Universal game-agnostic unary query tool returning loose ground/surface items
/// within immediate perception range (`ref_id`, `name`, `item_kind`, `distance_meters`)
/// so an agent can inspect IDs first and then compose `approach_object -> pickup_item` (M54-2).
pub const TOOL_SCAN_NEARBY_ITEMS: &str = "scan_nearby_items";

/// Backward-compatible macro MCP tool for approaching another NPC to verify a claim
/// (compiles directly into a 3-node `ActionGraphPlan`).
pub const TOOL_VERIFY_CLAIM_WITH_NPC: &str = "verify_claim_with_npc";

/// Concise, non-prescriptive game-agnostic behavioral protocol explaining what an
/// action pipeline is and giving brief illustrative examples (never rigid obligations).
pub const BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE: &str = "\
BEHAVIORAL ACTION PIPELINES (OPTIONAL WORLD-INTERACTION PRIMITIVE):
- You are a living person in this world, not a static chatbot. For ordinary conversation, simply speak naturally in-character.
- Whenever a situation genuinely motivates you to ACT in the world (not just talk), you may optionally compose a short multi-step action pipeline (up to 5 steps) via `execute_action_pipeline`, or inspect who is nearby with `scan_nearby_actors`.
- Illustrative examples of scenarios where a pipeline can make sense (examples only — never mandatory; choose freely based on your character):
  * Verifying a suspicious or high-stakes claim with a third party (`approach_actor` -> `talk_to_npc` -> if denied, `confront_player`).
  * Delegating a task to a subordinate or peer (`call_actor_over` -> `talk_to_npc`).
  * Retreating from danger or fetching help (`flee_from` -> `approach_actor` guard/ally -> `report_to_authority`).
  * Warning an ally or passing urgent news to another nearby person (`approach_actor` -> `talk_to_npc`).
  * Picking up a dropped or loose object nearby: first call `scan_nearby_items` to get its exact `ref_id`, then compose `approach_object` -> `pickup_item` (optionally followed by `confront_player` to thank or comment).
  * Idle NPC-to-NPC small-talk & ambient communication (`approach_actor` -> `talk_to_npc`): even when no fresh local crisis has arrived, living townsfolk and guards may naturally strike up a short grounded conversation about weather, rising prices/taxes, their daily shift or boredom, or broader world history and politics.
- Optional movement `pace` on locomotion steps: `walk` for calm errands, `run` for urgent personal news (e.g. a family emergency or dismissal), `sprint` for immediate danger/attacks.
- If you trigger a pipeline, say 1 brief natural in-character sentence and NEVER narrate tool names, steps, or mechanics aloud.";

/// Backward-compatible alias for `BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE`.
pub const COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE: &str =
    BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE;

/// Structured request parsed from a `verify_claim_with_npc` macro tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialVerificationRequest {
    /// Name, title, or entity ID of the NPC to approach and question.
    pub target_npc: String,
    /// Concise summary of the claim made by the player.
    pub claim_summary: String,
    /// Direct in-character question the NPC intends to ask the target.
    pub question_to_ask: String,
}

/// Complete outcome of a targeted NPC-to-NPC verification dialogue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SocialVerificationOutcome {
    pub commit_id: CommitId,
    pub asker_id: EntityId,
    pub asker_name: String,
    pub target_id: EntityId,
    pub target_name: String,
    pub claim_summary: String,
    pub asker_question_line: String,
    pub target_reply_line: String,
    pub asker_closing_line: String,
    pub spoken_commands: Vec<GameCommand>,
    pub target_tool_calls: Vec<ToolCall>,
    pub target_commands: Vec<GameCommand>,
    pub fact_node_id: EntityId,
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `execute_action_pipeline`.
pub fn execute_action_pipeline_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
        description: "Compose and run a short (1-5 step) in-world behavioral action pipeline (DAG) of movement, social, or consequence steps with optional outcome branches. Use only when your character genuinely wants to act in the world; never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "goal": {
                    "type": "string",
                    "description": "Short summary of what you intend to accomplish with this pipeline."
                },
                "steps": {
                    "type": "array",
                    "maxItems": 5,
                    "description": "Ordered or branching list of 1-5 atomic steps.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "kind": {
                                "type": "string",
                                "enum": [
                                    "approach_actor",
                                    "approach_object",
                                    "pickup_item",
                                    "call_actor_over",
                                    "talk_to_npc",
                                    "confront_player",
                                    "report_to_authority",
                                    "flee_from",
                                    "attack_target",
                                    "speak_ambient",
                                    "wait_seconds"
                                ]
                            },
                            "target": { "type": "string" },
                            "item_ref_id": { "type": "string", "description": "Exact ref_id from scan_nearby_items for approach_object / pickup_item." },
                            "item_name": { "type": "string", "description": "Human-readable item name for approach_object / pickup_item." },
                            "pace": {
                                "type": "string",
                                "enum": ["walk", "run", "sprint"],
                                "description": "Movement urgency: walk (calm), run (urgent personal news), sprint (immediate danger/attack)."
                            },
                            "topic": { "type": "string" },
                            "question": { "type": "string" },
                            "tone": { "type": "string" },
                            "authority": { "type": "string" },
                            "offender": { "type": "string" },
                            "summary": { "type": "string" },
                            "threat": { "type": "string" },
                            "line": { "type": "string" },
                            "seconds": { "type": "integer" },
                            "on_ok": { "type": "string" },
                            "on_fail": { "type": "string" },
                            "outcome_branches": {
                                "type": "object",
                                "description": "Optional map from dialogue outcome (confirmed, denied, referred_to, refused, hostile, neutral) to next step id."
                            }
                        },
                        "required": ["kind"]
                    }
                }
            },
            "required": ["goal", "steps"]
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `scan_nearby_actors`.
pub fn scan_nearby_actors_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SCAN_NEARBY_ACTORS.into(),
        description: "Inspect nearby living actors (names, IDs, distances, states) so you know who is physically reachable before planning an action pipeline.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "radius_meters": {
                    "type": "number",
                    "description": "Optional search radius in meters (default 25)."
                }
            },
            "required": []
        }),
    }
}

/// Returns the universal game-agnostic unary query `ToolDefinition` for `scan_nearby_items`.
pub fn scan_nearby_items_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SCAN_NEARBY_ITEMS.into(),
        description: "Inspect loose physical items lying on the ground or nearby surfaces (ref_id, name, item_kind, distance_meters) before composing an approach_object -> pickup_item pipeline.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "radius_meters": {
                    "type": "number",
                    "description": "Optional search radius in meters (default 10)."
                }
            },
            "required": []
        }),
    }
}

/// Returns the universal, game-agnostic MCP `ToolDefinition` for `verify_claim_with_npc`.
pub fn social_verification_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_VERIFY_CLAIM_WITH_NPC.into(),
        description: "Shortcut macro for an action pipeline that walks over to a nearby named NPC or authority and asks them directly to verify a suspicious claim. Never call for trivial chat; never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "target_npc": {
                    "type": "string",
                    "description": "Name, title, or ID of the nearby NPC to walk over to and question."
                },
                "claim_summary": {
                    "type": "string",
                    "description": "Short summary of the claim to verify."
                },
                "question_to_ask": {
                    "type": "string",
                    "description": "The direct in-character question you want to ask the target NPC."
                }
            },
            "required": ["target_npc", "claim_summary", "question_to_ask"]
        }),
    }
}

/// Parses a `SocialVerificationRequest` from raw MCP tool arguments.
pub fn parse_social_verification_request(args: &serde_json::Value) -> Option<SocialVerificationRequest> {
    let target_npc = args
        .get("target_npc")
        .or_else(|| args.get("target_npc_name_or_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let claim_summary = args
        .get("claim_summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unverified player claim")
        .to_string();
    let question_to_ask = args
        .get("question_to_ask")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&claim_summary)
        .to_string();

    Some(SocialVerificationRequest {
        target_npc,
        claim_summary,
        question_to_ask,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m50_4_behavior_protocol_is_game_agnostic_and_parses_requests() {
        let def = social_verification_tool_definition();
        assert_eq!(def.name, TOOL_VERIFY_CLAIM_WITH_NPC);
        assert_eq!(
            execute_action_pipeline_tool_definition().name,
            TOOL_EXECUTE_ACTION_PIPELINE
        );
        assert_eq!(
            scan_nearby_actors_tool_definition().name,
            TOOL_SCAN_NEARBY_ACTORS
        );
        assert!(
            !BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE
                .to_ascii_lowercase()
                .contains("skyrim"),
            "behavior_protocols must remain strictly game-agnostic"
        );

        let req = parse_social_verification_request(&json!({
            "target_npc": "Commander",
            "claim_summary": "Player claimed I was dismissed",
            "question_to_ask": "Did you actually dismiss me?"
        }))
        .expect("valid social verification request");
        assert_eq!(req.target_npc, "Commander");
        assert!(req.question_to_ask.contains("dismiss"));
    }
}
