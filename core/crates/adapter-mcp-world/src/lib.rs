use async_trait::async_trait;
use domain::{
    DomainError, DomainResult, GameCommand, NpcProfile, SceneContext, ToolCall, ToolDefinition,
    WorldActionMCPPort,
};
use std::collections::HashSet;

/// Portable semantic WorldActionMCPPort catalog (journal#10):
/// Inventory/Economy, Movement/Social/Combat, and World/Narrative tools.
pub struct PortableWorldMcpAdapter {
    supported_tools: HashSet<String>,
    max_currency_transfer: i64,
}

impl PortableWorldMcpAdapter {
    pub fn new(supported_tools: Vec<String>) -> Self {
        Self {
            supported_tools: supported_tools.into_iter().collect(),
            max_currency_transfer: 5000,
        }
    }

    fn catalog_definition(name: &str) -> Option<ToolDefinition> {
        let (desc, schema) = match name {
            "drop_item" => (
                "Drop an item from NPC inventory onto the ground.",
                serde_json::json!({ "type": "object", "properties": { "item_id": { "type": "string" }, "count": { "type": "integer" } }, "required": ["item_id"] }),
            ),
            "pickup_item" => (
                "Pick up a nearby item from the ground.",
                serde_json::json!({ "type": "object", "properties": { "item_ref": { "type": "string" } }, "required": ["item_ref"] }),
            ),
            "give_item" => (
                "Hand an item from NPC inventory to the player.",
                serde_json::json!({ "type": "object", "properties": { "item_id": { "type": "string" }, "count": { "type": "integer" } }, "required": ["item_id"] }),
            ),
            "request_item" => (
                "Ask the player to hand over a specific item.",
                serde_json::json!({ "type": "object", "properties": { "item_id": { "type": "string" } }, "required": ["item_id"] }),
            ),
            "give_currency" => (
                "Give currency (gold/rubles/cash) to the player.",
                serde_json::json!({ "type": "object", "properties": { "amount": { "type": "integer", "minimum": 1 } }, "required": ["amount"] }),
            ),
            "request_currency" => (
                "Request currency (gold/rubles/cash) from the player.",
                serde_json::json!({ "type": "object", "properties": { "amount": { "type": "integer", "minimum": 1 } }, "required": ["amount"] }),
            ),
            "open_trade" => (
                "Open the barter/trade interface with the player.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "follow_player" => (
                "Join and follow the player.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "unfollow" => (
                "Stop following the player and return to normal routine.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "lead_to_location" => (
                "Physically walk and lead the player toward a destination.",
                serde_json::json!({ "type": "object", "properties": { "location_id": { "type": "string" } }, "required": ["location_id"] }),
            ),
            "sit" => (
                "Sit down on a nearby chair or bench.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "attack_target" => (
                "Become hostile and attack a target.",
                serde_json::json!({ "type": "object", "properties": { "target_id": { "type": "string" } }, "required": ["target_id"] }),
            ),
            "flee" => (
                "Flee from immediate danger.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "cast_ability" => (
                "Cast a spell or game-specific ability.",
                serde_json::json!({ "type": "object", "properties": { "ability_id": { "type": "string" } }, "required": ["ability_id"] }),
            ),
            "advance_quest_stage" => (
                "Advance a quest stage triggered by dialogue outcome.",
                serde_json::json!({ "type": "object", "properties": { "quest_id": { "type": "string" }, "stage": { "type": "integer" } }, "required": ["quest_id", "stage"] }),
            ),
            "send_async_message" => (
                "Send an asynchronous message to the player (courier letter in Skyrim, PDA in S.T.A.L.K.E.R., SMS in GTA).",
                serde_json::json!({ "type": "object", "properties": { "subject": { "type": "string" }, "body": { "type": "string" } }, "required": ["subject", "body"] }),
            ),
            _ => return None,
        };

        Some(ToolDefinition {
            name: name.to_string(),
            description: desc.to_string(),
            parameters_schema: schema,
        })
    }
}

#[async_trait]
impl WorldActionMCPPort for PortableWorldMcpAdapter {
    fn eligible_tools(&self, npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
        npc.capabilities
            .iter()
            .filter(|cap| self.supported_tools.is_empty() || self.supported_tools.contains(cap.as_str()))
            .filter_map(|cap| Self::catalog_definition(cap))
            .collect()
    }

    async fn validate_and_translate(
        &self,
        npc: &NpcProfile,
        _scene: &SceneContext,
        call: &ToolCall,
    ) -> DomainResult<GameCommand> {
        if !self.supported_tools.is_empty() && !self.supported_tools.contains(&call.name) {
            return Err(DomainError::ActionRejected(format!(
                "tool '{}' is not supported by active WorldPack",
                call.name
            )));
        }
        if !npc.capabilities.contains(&call.name) {
            return Err(DomainError::ActionRejected(format!(
                "NPC '{}' lacks capability '{}'",
                npc.id, call.name
            )));
        }
        if Self::catalog_definition(&call.name).is_none() {
            return Err(DomainError::ActionRejected(format!(
                "unknown MCP tool '{}'",
                call.name
            )));
        }

        if call.name == "give_currency" || call.name == "request_currency" {
            let amount = call
                .arguments
                .get("amount")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| DomainError::ActionRejected("missing integer 'amount'".into()))?;
            if amount <= 0 || amount > self.max_currency_transfer {
                return Err(DomainError::ActionRejected(format!(
                    "currency amount {amount} out of allowed bounds (1..={})",
                    self.max_currency_transfer
                )));
            }
        }

        Ok(GameCommand::ExecuteWorldAction {
            request_id: call.id.clone(),
            npc_id: npc.id.clone(),
            tool_name: call.name.clone(),
            args: call.arguments.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_npc() -> NpcProfile {
        NpcProfile {
            id: "ralof".into(),
            name: "Ralof".into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: "riverwood".into(),
            factions: vec![],
            traits: vec![],
            base_lore: "Stormcloak".into(),
            player_relationship: 10.0,
            capabilities: vec!["give_currency".into(), "send_async_message".into()],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
        }
    }

    fn test_scene() -> SceneContext {
        SceneContext {
            location_id: "riverwood".into(),
            weather: None,
            game_time_hours: 10.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        }
    }

    #[tokio::test]
    async fn validates_allowed_tools_and_rejects_unauthorized_or_excessive_gold() {
        let mcp = PortableWorldMcpAdapter::new(vec![
            "give_currency".into(),
            "send_async_message".into(),
            "attack_target".into(),
        ]);
        let npc = test_npc();
        let scene = test_scene();

        assert_eq!(mcp.eligible_tools(&npc, &scene).len(), 2);

        // Valid gold transfer
        let ok = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "1".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 50 }),
                },
            )
            .await;
        assert!(ok.is_ok());

        // Reject excessive gold
        let too_much = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "2".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 999999 }),
                },
            )
            .await;
        assert!(too_much.is_err());

        // Reject capability NPC does not have
        let forbidden = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "3".into(),
                    name: "attack_target".into(),
                    arguments: serde_json::json!({ "target_id": "player" }),
                },
            )
            .await;
        assert!(forbidden.is_err());
    }
}
