use crate::model::EntityId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::RwLock;

/// PASM (State-Based Prompt Augmentation) dialogue phases for an NPC session
/// (journal#146, journal#147, journal#150).
///
/// Each phase injects a fresh, compact augmentation right before every LLM call
/// so long-running conversations never suffer from static system-prompt drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialoguePhase {
    /// First interaction turn with this NPC in the current session.
    Opening,
    /// Ongoing multi-turn dialogue with this NPC.
    ActiveDialogue,
    /// Urgent live sensory anomaly detected (weapon drawn, stealth, combat, nearby corpse).
    AnomalyAlert,
    /// Mid-iteration step after a read-only tool (`perceive_surroundings`) or empty-content
    /// tool call returned a `role: "tool"` observation; NPC must now speak aloud.
    AwaitingToolObservation,
    /// Step 2 of the Two-Step PASM Communication Iteration (journal#150):
    /// after speaking aloud, the NPC decides whether to invoke 0 (`NONE`), 1, or a chain of
    /// native in-game MCP tools (`give_currency`, `request_currency`, `look_at`, etc.).
    ActionDecision,
    /// Active quest negotiation / hand-in context.
    QuestNegotiation,
    /// Proactive wakeup triggered by the In-Game Agent Harness Scheduler (journal#158).
    ProactiveCallback,
    /// Farewell / conversation wrap-up.
    Closing,
}

impl DialoguePhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            DialoguePhase::Opening => "opening",
            DialoguePhase::ActiveDialogue => "active_dialogue",
            DialoguePhase::AnomalyAlert => "anomaly_alert",
            DialoguePhase::AwaitingToolObservation => "awaiting_tool_observation",
            DialoguePhase::ActionDecision => "action_decision",
            DialoguePhase::QuestNegotiation => "quest_negotiation",
            DialoguePhase::ProactiveCallback => "proactive_callback",
            DialoguePhase::Closing => "closing",
        }
    }
}

/// Per-NPC durable session state tracked by [`DialogueStateMachine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueSessionState {
    pub phase: DialoguePhase,
    pub turn_count: u32,
    pub last_tool_called: Option<String>,
    pub active_quest_hint: Option<String>,
    #[serde(default)]
    pub last_kg_commit_id: Option<String>,
    #[serde(default)]
    pub last_kg_nodes_count: usize,
}

impl Default for DialogueSessionState {
    fn default() -> Self {
        Self {
            phase: DialoguePhase::Opening,
            turn_count: 0,
            last_tool_called: None,
            active_quest_hint: None,
            last_kg_commit_id: None,
            last_kg_nodes_count: 0,
        }
    }
}

/// Core durability reminder injected on every spoken-dialogue phase so the model
/// never fakes physical actions with `*asterisks*` or leaks out-of-ACL facts, while
/// explicitly grounding every reply in the fresh Knowledge Graph snapshot loaded
/// before each turn (journal#160, journal#754).
const CORE_SPEECH_CONTRACT: &str = "PASM CONTRACT: A fresh Knowledge Graph snapshot for this exact turn has been queried and injected into your context — ALWAYS ground your answer in those fresh known facts/rumors/relationships. If you need additional live facts before answering (such as checking your relationship with someone via `get_relationship`, inspecting surroundings via `perceive_surroundings`, or listing timers via `list_callbacks`), you MAY call read-only query tool(s) FIRST before speaking. Otherwise, speak ONLY as your character in plain spoken words (1-3 concise sentences). NEVER narrate physical actions with *asterisks* or stage directions (e.g. never write *hands over gold* or *turns around*). Physical world actions are executed exclusively via native tool calls, never text. Respect your knowledge ACL: never claim facts not in your visible knowledge.";

/// Thread-safe per-NPC PASM State-Based Prompt Augmentation state machine.
#[derive(Debug, Default)]
pub struct DialogueStateMachine {
    sessions: RwLock<HashMap<EntityId, DialogueSessionState>>,
}

impl DialogueStateMachine {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
        }
    }

    /// Returns a snapshot of the current state for `npc_id` (or default `Opening`, turn 0).
    pub fn state_for(&self, npc_id: &str) -> DialogueSessionState {
        self.sessions
            .read()
            .unwrap()
            .get(npc_id)
            .cloned()
            .unwrap_or_default()
    }

    /// M41-1 (journal#754): Records that a fresh Knowledge Graph subgraph was queried
    /// for `npc_id` right before generating a reply on `commit_id`.
    pub fn record_kg_refresh(&self, npc_id: &str, commit_id: &str, nodes_count: usize) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.last_kg_commit_id = Some(commit_id.to_string());
        entry.last_kg_nodes_count = nodes_count;
    }

    /// Starts a new spoken turn (Step 1 of a Communication Iteration) for `npc_id`.
    /// Increments `turn_count`, selects the active [`DialoguePhase`], and returns
    /// `(phase, state_augmentation)`.
    pub fn begin_turn(
        &self,
        npc_id: &str,
        anomaly_tag: Option<&str>,
        active_quest_hint: Option<&str>,
    ) -> (DialoguePhase, String) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.turn_count = entry.turn_count.saturating_add(1);
        entry.active_quest_hint = active_quest_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let clean_anomaly = anomaly_tag.map(str::trim).filter(|s| !s.is_empty());

        let phase = if clean_anomaly.is_some() {
            DialoguePhase::AnomalyAlert
        } else if entry.active_quest_hint.is_some() {
            DialoguePhase::QuestNegotiation
        } else if entry.turn_count == 1 {
            DialoguePhase::Opening
        } else {
            DialoguePhase::ActiveDialogue
        };

        entry.phase = phase;
        let turn_count = entry.turn_count;
        let quest_hint = entry.active_quest_hint.clone();
        drop(map);

        let augmentation = match phase {
            DialoguePhase::Opening => format!(
                "[PASM PHASE: OPENING | turn={turn_count}] Greet or react naturally to the player based on your relationship and reputation. {CORE_SPEECH_CONTRACT}"
            ),
            DialoguePhase::ActiveDialogue => format!(
                "[PASM PHASE: ACTIVE_DIALOGUE | turn={turn_count}] Continue the conversation naturally and consistently with prior turns. {CORE_SPEECH_CONTRACT}"
            ),
            DialoguePhase::AnomalyAlert => format!(
                "[PASM PHASE: ANOMALY_ALERT | turn={turn_count}] URGENT LIVE SENSORY ALERT: {}. React immediately to this physical threat/anomaly in character. {CORE_SPEECH_CONTRACT}",
                clean_anomaly.unwrap_or("unusual activity nearby")
            ),
            DialoguePhase::QuestNegotiation => format!(
                "[PASM PHASE: QUEST_NEGOTIATION | turn={turn_count}] Active quest context: {}. Address the quest terms, progress, or reward clearly in character. {CORE_SPEECH_CONTRACT}",
                quest_hint.as_deref().unwrap_or("active quest")
            ),
            // Unreachable from begin_turn, handled defensively.
            DialoguePhase::AwaitingToolObservation
            | DialoguePhase::ActionDecision
            | DialoguePhase::ProactiveCallback
            | DialoguePhase::Closing => CORE_SPEECH_CONTRACT.to_string(),
        };

        (phase, augmentation)
    }

    /// Starts a proactive wakeup turn triggered by a scheduled harness callback (journal#158).
    pub fn begin_proactive_callback(
        &self,
        npc_id: &str,
        reason: &str,
        anomaly_tag: Option<&str>,
    ) -> (DialoguePhase, String) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.turn_count = entry.turn_count.saturating_add(1);
        entry.phase = DialoguePhase::ProactiveCallback;
        let turn_count = entry.turn_count;
        drop(map);

        let clean_anomaly = anomaly_tag
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|a| format!(" Live sensory note: {a}."))
            .unwrap_or_default();

        let augmentation = format!(
            "[PASM PHASE: PROACTIVE_CALLBACK | turn={turn_count}] Your own scheduled reminder just fired (reason: {reason}).{clean_anomaly} Initiate a brief, natural in-character remark or check-in with the player. {CORE_SPEECH_CONTRACT}"
        );

        (DialoguePhase::ProactiveCallback, augmentation)
    }

    /// Transitions `npc_id` into [`DialoguePhase::AwaitingToolObservation`] after one or more
    /// native tools returned `role: "tool"` observations, returning the fresh PASM augmentation.
    pub fn enter_tool_observation(
        &self,
        npc_id: &str,
        tool_names: &[String],
    ) -> (DialoguePhase, String) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.phase = DialoguePhase::AwaitingToolObservation;
        if let Some(last) = tool_names.last() {
            entry.last_tool_called = Some(last.clone());
        }
        let turn_count = entry.turn_count;
        drop(map);

        let tools_str = if tool_names.is_empty() {
            "tool".to_string()
        } else {
            tool_names.join(", ")
        };

        let augmentation = format!(
            "[PASM PHASE: AWAITING_TOOL_OBSERVATION | turn={turn_count} | tools={tools_str}] You just received the real tool observation(s) above. Now deliver your grounded in-character spoken reply to the player incorporating what you observed or did. Do NOT repeat the same tool call. {CORE_SPEECH_CONTRACT}"
        );

        (DialoguePhase::AwaitingToolObservation, augmentation)
    }

    /// Step 2 of the Two-Step PASM Communication Iteration (journal#150):
    /// transitions `npc_id` into [`DialoguePhase::ActionDecision`] right after the NPC produced
    /// its spoken text, asking the model whether to invoke 0 (`NONE`), 1, or a chain of native
    /// in-game MCP tools to physically carry out what it just said or decided.
    pub fn enter_action_decision(
        &self,
        npc_id: &str,
        available_tool_names: &[String],
    ) -> (DialoguePhase, String) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.phase = DialoguePhase::ActionDecision;
        let turn_count = entry.turn_count;
        drop(map);

        let tool_list = if available_tool_names.is_empty() {
            "none".to_string()
        } else {
            available_tool_names.join(", ")
        };

        let augmentation = format!(
            "[PASM PHASE: ACTION_DECISION | turn={turn_count} | eligible_tools={tool_list}] \
You just spoke that reply aloud to the player. Now decide purely on side-effecting in-game or harness actions: \
if your reply promised, agreed to, or requires one or more actions right now (for example giving gold with `give_currency`, requesting gold/items with `request_currency`/`request_item`, turning with `look_at`, adjusting your relationship rating with `adjust_relationship`, scheduling/cancelling a timer with `schedule_callback`/`cancel_callback`, sending a courier with `send_async_message`, or starting a quest with `start_template_quest`), invoke the native tool call(s) now (you may invoke multiple in parallel or chain them). \
If NO action is needed, call NO tools and reply with exactly `NONE`. Never describe actions in text. \
STRICT GUARDRAIL: NEVER call `report_crime` or `attack_target` for news, warnings (like dragon sightings in Helgen), rumors, haggling, or mild rudeness — ONLY for explicit violent threats against people here or confessed real crimes."
        );

        (DialoguePhase::ActionDecision, augmentation)
    }

    /// Explicitly marks the conversation with `npc_id` as wrapping up.
    pub fn enter_closing(&self, npc_id: &str) -> (DialoguePhase, String) {
        let mut map = self.sessions.write().unwrap();
        let entry = map.entry(npc_id.to_string()).or_default();
        entry.phase = DialoguePhase::Closing;
        let turn_count = entry.turn_count;
        drop(map);

        let augmentation = format!(
            "[PASM PHASE: CLOSING | turn={turn_count}] Offer a brief, natural farewell in character. {CORE_SPEECH_CONTRACT}"
        );
        (DialoguePhase::Closing, augmentation)
    }

    /// Finalizes a completed Communication Iteration, settling transient phases into
    /// [`DialoguePhase::ActiveDialogue`] for the next turn.
    pub fn complete_turn(&self, npc_id: &str) {
        let mut map = self.sessions.write().unwrap();
        if let Some(entry) = map.get_mut(npc_id)
            && entry.phase != DialoguePhase::Closing
        {
            entry.phase = DialoguePhase::ActiveDialogue;
        }
    }

    /// Resets session state for a single NPC.
    pub fn reset_npc(&self, npc_id: &str) {
        self.sessions.write().unwrap().remove(npc_id);
    }

    /// Clears all NPC dialogue states (e.g. on save load / new game).
    pub fn clear_all(&self) {
        self.sessions.write().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasm_transitions_and_phase_augmentations() {
        let fsm = DialogueStateMachine::new();
        let npc = "0x0002BF9E";

        // Initial default state
        let init = fsm.state_for(npc);
        assert_eq!(init.phase, DialoguePhase::Opening);
        assert_eq!(init.turn_count, 0);

        // Turn 1 -> Opening
        let (p1, aug1) = fsm.begin_turn(npc, None, None);
        assert_eq!(p1, DialoguePhase::Opening);
        assert!(aug1.contains("OPENING"));
        assert!(aug1.contains("turn=1"));
        assert!(aug1.contains("NEVER narrate physical actions with *asterisks*"));

        // Enter AwaitingToolObservation
        let (p_obs, aug_obs) =
            fsm.enter_tool_observation(npc, &["perceive_surroundings".to_string()]);
        assert_eq!(p_obs, DialoguePhase::AwaitingToolObservation);
        assert!(aug_obs.contains("AWAITING_TOOL_OBSERVATION"));
        assert!(aug_obs.contains("perceive_surroundings"));
        assert_eq!(
            fsm.state_for(npc).last_tool_called.as_deref(),
            Some("perceive_surroundings")
        );

        // Enter ActionDecision (Step 2 of Communication Iteration)
        let (p_act, aug_act) = fsm.enter_action_decision(
            npc,
            &["give_currency".to_string(), "look_at".to_string()],
        );
        assert_eq!(p_act, DialoguePhase::ActionDecision);
        assert!(aug_act.contains("ACTION_DECISION"));
        assert!(aug_act.contains("give_currency, look_at"));
        assert!(aug_act.contains("NONE"));

        // Complete turn -> settles to ActiveDialogue
        fsm.complete_turn(npc);
        assert_eq!(fsm.state_for(npc).phase, DialoguePhase::ActiveDialogue);

        // Turn 2 -> ActiveDialogue
        let (p2, aug2) = fsm.begin_turn(npc, None, None);
        assert_eq!(p2, DialoguePhase::ActiveDialogue);
        assert!(aug2.contains("ACTIVE_DIALOGUE"));
        assert!(aug2.contains("turn=2"));

        // Turn 3 with anomaly -> AnomalyAlert takes precedence over QuestNegotiation
        let (p3, aug3) = fsm.begin_turn(
            npc,
            Some("[LIVE: player_weapon_drawn, dist=3.2m]"),
            Some("Golden Claw"),
        );
        assert_eq!(p3, DialoguePhase::AnomalyAlert);
        assert!(aug3.contains("ANOMALY_ALERT"));
        assert!(aug3.contains("player_weapon_drawn"));

        // Turn 4 with quest hint (no anomaly) -> QuestNegotiation
        let (p4, aug4) = fsm.begin_turn(npc, None, Some("Retrieve the Golden Claw"));
        assert_eq!(p4, DialoguePhase::QuestNegotiation);
        assert!(aug4.contains("QUEST_NEGOTIATION"));
        assert!(aug4.contains("Retrieve the Golden Claw"));

        // ProactiveCallback (journal#158)
        let (p_cb, aug_cb) = fsm.begin_proactive_callback(
            npc,
            "Player has been quiet for 5 minutes",
            Some("[LIVE: dist=4.0m]"),
        );
        assert_eq!(p_cb, DialoguePhase::ProactiveCallback);
        assert!(aug_cb.contains("PROACTIVE_CALLBACK"));
        assert!(aug_cb.contains("5 minutes"));
        assert!(aug_cb.contains("get_relationship"));

        // Closing
        let (p_close, aug_close) = fsm.enter_closing(npc);
        assert_eq!(p_close, DialoguePhase::Closing);
        assert!(aug_close.contains("CLOSING"));

        // Reset NPC
        fsm.reset_npc(npc);
        assert_eq!(fsm.state_for(npc).turn_count, 0);
        assert_eq!(fsm.state_for(npc).phase, DialoguePhase::Opening);
    }

    #[test]
    fn pasm_preserves_per_npc_isolation() {
        let fsm = DialogueStateMachine::new();

        let (p_ralof_1, _) = fsm.begin_turn("ralof", None, None);
        assert_eq!(p_ralof_1, DialoguePhase::Opening);
        fsm.complete_turn("ralof");
        let (p_ralof_2, _) = fsm.begin_turn("ralof", None, None);
        assert_eq!(p_ralof_2, DialoguePhase::ActiveDialogue);

        // Second NPC starts fresh at Opening, turn 1!
        let (p_amren_1, aug_amren) = fsm.begin_turn("amren", None, None);
        assert_eq!(p_amren_1, DialoguePhase::Opening);
        assert!(aug_amren.contains("turn=1"));

        // Resetting Ralof does not affect Amren
        fsm.reset_npc("ralof");
        assert_eq!(fsm.state_for("ralof").turn_count, 0);
        assert_eq!(fsm.state_for("amren").turn_count, 1);

        // clear_all wipes both
        fsm.clear_all();
        assert_eq!(fsm.state_for("amren").turn_count, 0);
    }
}
