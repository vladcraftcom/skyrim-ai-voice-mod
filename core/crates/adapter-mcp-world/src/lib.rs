use async_trait::async_trait;
use domain::{
    DomainError, DomainResult, GameCommand, NpcProfile, SceneContext, ToolCall, ToolDefinition,
    ToolKind, WorldActionMCPPort,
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
                "Become hostile, draw weapon, and attack a target ('player' or actor FormID) when severely provoked, threatened, or hearing a confession of murder/regicide.",
                serde_json::json!({ "type": "object", "properties": { "target_id": { "type": "string", "description": "'player' or target FormID" } }, "required": ["target_id"] }),
            ),
            "report_crime" => (
                "Report the player's public disturbance, insults to guards/Jarl, threats, hooliganism, or confessed crimes to the Hold Guard to issue a real Skyrim bounty in gold (e.g. 40-100 for disturbing the peace / insulting guards, 250-1000 for threats or confessing murder/regicide).",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "amount": { "type": "integer", "minimum": 20, "maximum": 1000, "description": "Bounty in septims (40-100 for hooliganism/insults, 250-1000 for threats/murder confession)" },
                        "reason": { "type": "string", "description": "Short reason for the bounty" },
                        "violent": { "type": "boolean", "description": "True for threats/violence/murder confession, false for non-violent hooliganism/insults" }
                    },
                    "required": ["amount", "reason"]
                }),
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
            "look_at" => (
                "Physically turn your body to look toward a target actor ('player' or FormID) or angle offset in degrees.",
                serde_json::json!({ "type": "object", "properties": { "target_actor_id": { "type": "string" }, "angle_offset_deg": { "type": "number" } } }),
            ),
            "perceive_surroundings" => (
                "Inspect your immediate physical sight and hearing observations (read-only working memory).",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "get_relationship" => (
                "Query your character's personal relationship rating, tier, and reasons toward 'player' or another NPC (by name or FormID). Read-only; callable before speaking.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "'player' or target NPC name / FormID" }
                    },
                    "required": ["target"]
                }),
            ),
            "adjust_relationship" => (
                "Adjust your own personal relationship rating toward 'player' or another NPC based on dialogue or actions (clamped to [-15, +15] per turn by Gatekeeper).",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "'player' or target NPC name / FormID" },
                        "delta": { "type": "number", "minimum": -15, "maximum": 15 },
                        "reason": { "type": "string" }
                    },
                    "required": ["target", "delta", "reason"]
                }),
            ),
            "schedule_callback" => (
                "Schedule a deferred or recurring callback back to yourself (e.g., idle check-in after 300s or follow-up in 4 game hours) with Zero-LLM guards.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "label": { "type": "string" },
                        "delay_or_interval": { "type": "number", "exclusiveMinimum": 0 },
                        "clock_mode": { "type": "string", "enum": ["real_time_secs", "game_time_hours"] },
                        "recurring": { "type": "boolean" },
                        "reason": { "type": "string" },
                        "only_if_idle_secs": { "type": "integer", "minimum": 0 },
                        "only_if_player_near_meters": { "type": "number", "minimum": 0 },
                        "only_if_not_in_combat": { "type": "boolean" },
                        "max_triggers": { "type": "integer", "minimum": 1, "maximum": 20 }
                    },
                    "required": ["label", "delay_or_interval", "reason"]
                }),
            ),
            "cancel_callback" => (
                "Cancel one of your active scheduled callbacks by its id or label.",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id_or_label": { "type": "string" }
                    },
                    "required": ["id_or_label"]
                }),
            ),
            "list_callbacks" => (
                "List your currently active scheduled callbacks/timers. Read-only; callable before speaking.",
                serde_json::json!({ "type": "object", "properties": {} }),
            ),
            "think_aloud" => (
                "Speak an unaddressed thought or mutter aloud into the world (to yourself, not directed at the player or any specific listener).",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "thought": { "type": "string", "description": "Short natural 1-sentence thought muttered aloud to yourself." }
                    },
                    "required": ["thought"]
                }),
            ),
            "start_template_quest" => (
                "Offer and start a dynamic procedural quest for the player (kill_target, steal_item, persuade_npc, fetch_item, deliver_note).",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "description": { "type": "string" },
                        "reward_gold": { "type": "integer" },
                        "template": { "type": "object" }
                    },
                    "required": ["title", "template"]
                }),
            ),
            "get_emotional_state" => (
                "Inspect your own current qualitative emotional well-being / mood (never raw percentages).",
                serde_json::json!({ "type": "object", "properties": {}, "required": [] }),
            ),
            domain::TOOL_VERIFY_CLAIM_WITH_NPC => {
                return Some(domain::social_verification_tool_definition());
            }
            domain::TOOL_EXECUTE_ACTION_PIPELINE => {
                return Some(domain::execute_action_pipeline_tool_definition());
            }
            domain::TOOL_SCAN_NEARBY_ACTORS => {
                return Some(domain::scan_nearby_actors_tool_definition());
            }
            _ => return None,
        };

        let kind = match name {
            "perceive_surroundings" | "get_relationship" | "list_callbacks" | "get_emotional_state" => ToolKind::Query,
            _ => ToolKind::Action,
        };

        Some(ToolDefinition {
            name: name.to_string(),
            description: desc.to_string(),
            parameters_schema: schema,
            kind,
        })
    }
}

#[async_trait]
impl WorldActionMCPPort for PortableWorldMcpAdapter {
    fn eligible_tools(&self, npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
        let mut tools: Vec<ToolDefinition> = npc
            .capabilities
            .iter()
            .filter(|cap| self.supported_tools.is_empty() || self.supported_tools.contains(cap.as_str()))
            .filter_map(|cap| Self::catalog_definition(cap))
            .collect();
        // Universal living-world social & consequence tools every living NPC naturally possesses:
        // opinion formation, reporting public disturbance/bounties, self-defense/hostility, and mood.
        for universal in [
            "get_emotional_state",
            "adjust_relationship",
            "report_crime",
            "attack_target",
            domain::TOOL_VERIFY_CLAIM_WITH_NPC,
            domain::TOOL_EXECUTE_ACTION_PIPELINE,
            domain::TOOL_SCAN_NEARBY_ACTORS,
        ] {
            if (self.supported_tools.is_empty() || self.supported_tools.contains(universal)
                || matches!(
                    universal,
                    "adjust_relationship"
                        | "report_crime"
                        | "attack_target"
                        | "get_emotional_state"
                        | domain::TOOL_VERIFY_CLAIM_WITH_NPC
                        | domain::TOOL_EXECUTE_ACTION_PIPELINE
                        | domain::TOOL_SCAN_NEARBY_ACTORS
                ))
                && !tools.iter().any(|t| t.name == universal)
            {
                if let Some(def) = Self::catalog_definition(universal) {
                    tools.push(def);
                }
            }
        }
        tools
    }

    async fn validate_and_translate(
        &self,
        npc: &NpcProfile,
        _scene: &SceneContext,
        call: &ToolCall,
    ) -> DomainResult<GameCommand> {
        if call.name == "get_emotional_state" {
            let qualitative = domain::describe_mood_qualitative(npc.mood_score);
            return Ok(GameCommand::ExecuteWorldAction {
                request_id: call.id.clone(),
                npc_id: npc.id.clone(),
                tool_name: "get_emotional_state".into(),
                args: serde_json::json!({
                    "npc_name": npc.name,
                    "emotional_state": qualitative,
                }),
            });
        }
        let is_universal_consequence = matches!(
            call.name.as_str(),
            "adjust_relationship"
                | "report_crime"
                | "attack_target"
                | domain::TOOL_VERIFY_CLAIM_WITH_NPC
                | domain::TOOL_EXECUTE_ACTION_PIPELINE
                | domain::TOOL_SCAN_NEARBY_ACTORS
        );
        if !is_universal_consequence
            && !self.supported_tools.is_empty()
            && !self.supported_tools.contains(&call.name)
        {
            return Err(DomainError::ActionRejected(format!(
                "tool '{}' is not supported by active WorldPack",
                call.name
            )));
        }
        if !is_universal_consequence && !npc.capabilities.contains(&call.name) {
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

        match call.name.as_str() {
            "give_currency" => {
                let amount = call.arguments.get("amount").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
                Ok(GameCommand::TransferCurrency {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    npc_name: npc.name.clone(),
                    amount,
                    direction: "npc_to_player".to_string(),
                })
            }
            "request_currency" => {
                let amount = call.arguments.get("amount").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
                let prompt = call
                    .arguments
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{} requests {} Gold from you. Accept?", npc.name, amount));
                Ok(GameCommand::RequestPlayerConsent {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    npc_name: npc.name.clone(),
                    prompt,
                    item_form_id: "0x0000000F".to_string(),
                    amount,
                })
            }
            "request_item" => {
                let item_id = call
                    .arguments
                    .get("item_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("0x0000000F")
                    .to_string();
                let amount = call.arguments.get("count").and_then(|v| v.as_i64()).unwrap_or(1).max(1) as i32;
                let prompt = call
                    .arguments
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{} asks for {}x {}. Give item?", npc.name, amount, item_id));
                Ok(GameCommand::RequestPlayerConsent {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    npc_name: npc.name.clone(),
                    prompt,
                    item_form_id: item_id,
                    amount,
                })
            }
            "send_async_message" => {
                let subject = call
                    .arguments
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("A Message")
                    .to_string();
                let body = call
                    .arguments
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Ok(GameCommand::SpawnCourierNote {
                    request_id: Some(call.id.clone()),
                    quest_id: format!("ai_msg_{}", call.id),
                    sender: npc.name.clone(),
                    title: subject,
                    body,
                    target_location_id: _scene.location_id.clone(),
                })
            }
            "look_at" => {
                let target_actor_id = call
                    .arguments
                    .get("target_actor_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let angle_offset_deg = call
                    .arguments
                    .get("angle_offset_deg")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32;
                Ok(GameCommand::LookAt {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    target_actor_id,
                    angle_offset_deg,
                })
            }
            "think_aloud" => {
                let thought = call
                    .arguments
                    .get("thought")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if thought.is_empty() {
                    return Err(DomainError::ActionRejected(
                        "think_aloud requires non-empty 'thought'".into(),
                    ));
                }
                Ok(GameCommand::NpcSpeakAmbient {
                    request_id: call.id.clone(),
                    npc_id: npc.id.clone(),
                    npc_name: npc.name.clone(),
                    text: thought,
                    audio_path: None,
                    duration_ms: 2500,
                    voice_profile: npc.voice_profile.clone(),
                    spatial_3d: true,
                })
            }
            _ => Ok(GameCommand::ExecuteWorldAction {
                request_id: call.id.clone(),
                npc_id: npc.id.clone(),
                tool_name: call.name.clone(),
                args: call.arguments.clone(),
            }),
        }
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
            birthsign: None,
            mood_score: 50,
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

        // 2 capability tools (give_currency, send_async_message) + 7 universal living-world/behavioral tools
        assert_eq!(mcp.eligible_tools(&npc, &scene).len(), 9);
        assert!(
            mcp.eligible_tools(&npc, &scene)
                .iter()
                .any(|t| t.name == domain::TOOL_EXECUTE_ACTION_PIPELINE)
        );
        assert!(
            mcp.eligible_tools(&npc, &scene)
                .iter()
                .any(|t| t.name == domain::TOOL_SCAN_NEARBY_ACTORS)
        );
        assert!(
            mcp.eligible_tools(&npc, &scene)
                .iter()
                .any(|t| t.name == domain::TOOL_VERIFY_CLAIM_WITH_NPC)
        );
        let verify_cmd = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "v1".into(),
                    name: domain::TOOL_VERIFY_CLAIM_WITH_NPC.into(),
                    arguments: serde_json::json!({
                        "target_npc": "Ярл Балгруф",
                        "claim_summary": "Игрок заявил, что Ярл уволил Герду",
                        "question_to_ask": "Мой ярл, вы правда меня уволили?"
                    }),
                },
            )
            .await
            .expect("verify_claim_with_npc must be universally allowed");
        assert!(matches!(
            verify_cmd,
            GameCommand::ExecuteWorldAction { ref tool_name, .. }
            if tool_name == domain::TOOL_VERIFY_CLAIM_WITH_NPC
        ));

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

        // Reject non-universal capability NPC does not have (attack_target is universal self-defense)
        let forbidden = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "3".into(),
                    name: "give_item".into(),
                    arguments: serde_json::json!({ "item_id": "0x0001397E", "count": 1 }),
                },
            )
            .await;
        assert!(forbidden.is_err());
    }

    #[tokio::test]
    async fn translates_live_skyrim_execution_mcp_tools() {
        let tools = vec![
            "give_currency".into(),
            "request_currency".into(),
            "send_async_message".into(),
            "look_at".into(),
            "perceive_surroundings".into(),
            "start_template_quest".into(),
        ];
        let mcp = PortableWorldMcpAdapter::new(tools.clone());
        let mut npc = test_npc();
        npc.capabilities = tools;
        let scene = test_scene();

        let cmd_gold = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "c1".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 75 }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            cmd_gold,
            GameCommand::TransferCurrency { amount: 75, ref direction, .. } if direction == "npc_to_player"
        ));

        let cmd_consent = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "c2".into(),
                    name: "request_currency".into(),
                    arguments: serde_json::json!({ "amount": 40 }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            cmd_consent,
            GameCommand::RequestPlayerConsent { amount: 40, .. }
        ));

        let cmd_courier = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "c3".into(),
                    name: "send_async_message".into(),
                    arguments: serde_json::json!({ "subject": "Urgent", "body": "Meet me." }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(cmd_courier, GameCommand::SpawnCourierNote { .. }));

        let cmd_look = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "c4".into(),
                    name: "look_at".into(),
                    arguments: serde_json::json!({ "target_actor_id": "player" }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(cmd_look, GameCommand::LookAt { .. }));

        let cmd_quest = mcp
            .validate_and_translate(
                &npc,
                &scene,
                &ToolCall {
                    id: "c5".into(),
                    name: "start_template_quest".into(),
                    arguments: serde_json::json!({
                        "title": "Hunt Bandit",
                        "reward_gold": 150,
                        "template": { "kind": "kill_target", "target_base_form_id": "0x00039D5E", "target_name": "Bandit" }
                    }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            cmd_quest,
            GameCommand::ExecuteWorldAction { ref tool_name, .. } if tool_name == "start_template_quest"
        ));
    }
}
