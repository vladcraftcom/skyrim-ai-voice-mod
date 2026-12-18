//! Standalone Game-Agnostic NPC Behavioral Primitives Layer (M50-4, journal#891, journal#892, journal#893).
//!
//! Deliberately decoupled from BOTH the Knowledge Graph (`KnowledgeGraphPort`) and
//! game-specific adapters (Skyrim SKSE, future S.T.A.L.K.E.R. bridge, etc.).
//!
//! The Knowledge Graph stores pure epistemic memory & provenance (`INV-1`).
//! This module defines reusable cognitive & social behavioral primitives that any
//! NPC-controlling agent in any game world can invoke:
//! - Incoming Claim Evaluation Protocol (`COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE`)
//! - Targeted Social Claim Verification (`verify_claim_with_npc` tool schema + request/outcome types)

use crate::model::{CommitId, EntityId};
use crate::ports::{ToolCall, ToolDefinition, ToolKind};
use crate::protocol::GameCommand;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Universal game-agnostic MCP tool name for physically approaching another NPC
/// and initiating a targeted verification dialogue about a player's claim.
pub const TOOL_VERIFY_CLAIM_WITH_NPC: &str = "verify_claim_with_npc";

/// Game-agnostic cognitive protocol instructing NPC agents WHEN to actively verify
/// a player's claim by walking over and asking another reachable NPC vs. reacting
/// naturally without over-triggering on casual chatter.
pub const COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE: &str = "\
COGNITIVE CLAIM-VERIFICATION PROTOCOL (BEHAVIORAL PRIMITIVE):
- When the player makes a casual remark or harmless banter: react naturally in-character. Do NOT invoke verification tools for trivial chat.
- When the player makes a HIGH-STAKES, PERSONAL, OR SUSPICIOUS CLAIM attributed to a specific person or authority who is reachable nearby (for example: 'your boss fired you', 'the commander cancelled your pay', 'your partner sent me to collect the debt') AND you have no direct memory of it:
  1. React with brief, natural human emotion (1 short sentence of shock, disbelief, or resolve — e.g., deciding to go ask them yourself).
  2. Silently invoke `verify_claim_with_npc(target_npc, claim_summary, question_to_ask)` so you physically walk over and ask that person directly.
  3. NEVER narrate the tool name or mechanics aloud.";

/// Structured request parsed from a `verify_claim_with_npc` tool call.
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

/// Returns the universal, game-agnostic MCP `ToolDefinition` for `verify_claim_with_npc`.
pub fn social_verification_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_VERIFY_CLAIM_WITH_NPC.into(),
        description: "Physically walk over to a nearby named NPC or authority and ask them directly to verify a high-stakes or suspicious claim the player just made about them. Never call for trivial chat; never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "target_npc": {
                    "type": "string",
                    "description": "Name, title, or ID of the nearby NPC to walk over to and question (e.g. 'Jarl Balgruuf', 'Ярл Балгруф', 'Commander', '0x0001A677')."
                },
                "claim_summary": {
                    "type": "string",
                    "description": "Short summary of the claim to verify (e.g. 'Player claims the Jarl fired Gerda')."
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
        assert!(
            !COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE
                .to_ascii_lowercase()
                .contains("skyrim"),
            "behavior_protocols must remain strictly game-agnostic (portable to S.T.A.L.K.E.R. and other worlds)"
        );

        let req = parse_social_verification_request(&json!({
            "target_npc": "Ярл Балгруф",
            "claim_summary": "Игрок заявил, что Ярл уволил Герду",
            "question_to_ask": "Мой ярл, это правда, что вы меня уволили?"
        }))
        .expect("valid social verification request");
        assert_eq!(req.target_npc, "Ярл Балгруф");
        assert!(req.question_to_ask.contains("уволили"));
    }
}
