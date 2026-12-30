//! Declarative Multi-Stage Quest Lifecycle Engine (M19-1, journal#388, journal#389).
//!
//! Game-agnostic state machine that tracks `QuestBlueprint`s authored by `ConsequenceDirector`:
//! - Activation triggers: `Immediate`, `OnReadLetter`, `OnTalkToNpc`, `OnEnterLocation`, `OnAcquireItem`
//! - Chained multi-stage objectives: `KillTarget`, `TalkToNpc`, `ReadLetter`, `AcquireItem`,
//!   `DeliverItem`, `VisitLocation`, `ClearSkirmish` (with per-stage `on_enter_spawns`)
//! - Failure branching: `NpcDied`, `TimeExpired`, `CrimeCommittedIn`
//! - Success & failure outcome bundles (`QuestOutcomeSpec`)

use crate::protocol::GameEvent;
use consequence_engine::{
    GameDirective, QuestActivationTrigger, QuestBlueprint, QuestFailureRule, QuestObjectiveRule,
    QuestOutcomeSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Lifecycle state of a declarative multi-stage quest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QuestLifecycleStatus {
    /// Authored (e.g., courier letter dispatched) but waiting for its `QuestActivationTrigger`.
    Dormant,
    /// Active on stage `stage_index` (`0..blueprint.stages.len()`).
    Active { stage_index: usize },
    /// All stages completed; `on_success` applied.
    Completed,
    /// A `QuestFailureRule` triggered; `on_failure` applied.
    Failed { reason: String },
}

/// Live tracked state of one authored `QuestBlueprint`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedQuest {
    pub blueprint: QuestBlueprint,
    pub status: QuestLifecycleStatus,
    pub authored_game_time: f64,
    #[serde(default)]
    pub activated_game_time: Option<f64>,
    #[serde(default)]
    pub completed_game_time: Option<f64>,
    /// Semantic tag -> runtime handle (e.g. FormID hex) bound when spawned in-world.
    #[serde(default)]
    pub bound_handles: HashMap<String, String>,
    /// Assigned native Skyrim ESP quest slot index (`0..16`, M24-4 / M24-5 #460).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_slot: Option<u8>,
}

/// Transition emitted by `QuestLifecycleEngine` for host adapters to dispatch spawns,
/// commit KG aftermath, notify HUD, and fire telemetry callbacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "transition", rename_all = "snake_case")]
pub enum QuestTransitionEvent {
    Authored {
        quest_id: String,
        title: String,
        dormant: bool,
        opening_directives: Vec<GameDirective>,
    },
    Activated {
        quest_id: String,
        title: String,
        stage_id: String,
        stage_summary: String,
        on_enter_spawns: Vec<GameDirective>,
    },
    StageAdvanced {
        quest_id: String,
        title: String,
        from_stage_id: String,
        to_stage_id: String,
        to_stage_summary: String,
        on_enter_spawns: Vec<GameDirective>,
    },
    /// M24-4 (#464): Non-linear DAG branch transition chosen by player action/dialogue.
    StageBranched {
        quest_id: String,
        title: String,
        from_stage_id: String,
        to_stage_id: String,
        choice_label: String,
        to_stage_summary: String,
        on_enter_spawns: Vec<GameDirective>,
    },
    Completed {
        quest_id: String,
        title: String,
        outcome: QuestOutcomeSpec,
    },
    Failed {
        quest_id: String,
        title: String,
        reason: String,
        outcome: QuestOutcomeSpec,
    },
}

/// Game-agnostic multi-stage quest lifecycle engine.
#[derive(Debug, Default)]
pub struct QuestLifecycleEngine {
    quests: HashMap<String, TrackedQuest>,
    order: Vec<String>,
    /// Global semantic tag (lowercase) -> runtime handle (e.g. spawned FormID / letter FormID).
    global_handles: HashMap<String, String>,
    /// 16-slot native Skyrim QUST pool allocation bitmap (`SkyrimAI_QuestSlot_00..15`, #460).
    slot_in_use: [bool; 16],
}

impl QuestLifecycleEngine {
    pub fn new() -> Self {
        Self::default()
    }

    fn allocate_native_slot(slot_in_use: &mut [bool; 16]) -> Option<u8> {
        for (idx, used) in slot_in_use.iter_mut().enumerate() {
            if !*used {
                *used = true;
                return Some(idx as u8);
            }
        }
        None
    }

    fn release_native_slot(slot_in_use: &mut [bool; 16], slot: Option<u8>) {
        if let Some(idx) = slot
            && (idx as usize) < slot_in_use.len()
        {
            slot_in_use[idx as usize] = false;
        }
    }

    /// Returns the assigned native quest slot (`0..16`) for `quest_id`, if active/bound.
    pub fn native_slot_for(&self, quest_id: &str) -> Option<u8> {
        self.quests.get(quest_id).and_then(|q| q.native_slot)
    }

    /// Explicitly advances an active quest along a matching `QuestBranchEdge` (M24-4, #464).
    pub fn advance_branch(
        &mut self,
        quest_id: &str,
        choice_keyword: &str,
    ) -> Option<QuestTransitionEvent> {
        let tracked = self.quests.get_mut(quest_id)?;
        let QuestLifecycleStatus::Active { stage_index } = tracked.status else {
            return None;
        };
        let stage = tracked.blueprint.stages.get(stage_index)?;
        let kw_lower = choice_keyword.trim().to_ascii_lowercase();
        let edge = stage.branches.iter().find(|b| {
            b.trigger_keyword.eq_ignore_ascii_case(&kw_lower)
                || kw_lower.contains(&b.trigger_keyword.to_ascii_lowercase())
        })?;
        let target_idx = tracked
            .blueprint
            .stages
            .iter()
            .position(|s| s.stage_id == edge.next_stage_id)?;
        let from_stage_id = stage.stage_id.clone();
        let choice_label = edge.choice_label.clone();
        let target_stage = &tracked.blueprint.stages[target_idx];
        let ev = QuestTransitionEvent::StageBranched {
            quest_id: tracked.blueprint.quest_id.clone(),
            title: tracked.blueprint.title.clone(),
            from_stage_id,
            to_stage_id: target_stage.stage_id.clone(),
            choice_label,
            to_stage_summary: target_stage.summary.clone(),
            on_enter_spawns: target_stage.on_enter_spawns.clone(),
        };
        tracked.status = QuestLifecycleStatus::Active {
            stage_index: target_idx,
        };
        Some(ev)
    }

    /// Registers a new `QuestBlueprint`.
    /// - `Immediate` quests emit `Authored { dormant: false }` followed immediately by `Activated`
    ///   (or `Completed` if the blueprint has 0 stages).
    /// - Deferred-trigger quests stay `Dormant` and emit only `Authored { dormant: true }` with
    ///   `opening_directives` (e.g., `DeliverContract` courier letter).
    pub fn register_quest(
        &mut self,
        blueprint: QuestBlueprint,
        game_time_hours: f64,
    ) -> Vec<QuestTransitionEvent> {
        let quest_id = blueprint.quest_id.clone();
        let title = blueprint.title.clone();
        let opening_directives = blueprint.opening_directives.clone();
        let immediate = matches!(blueprint.activation, QuestActivationTrigger::Immediate);

        let mut events = vec![QuestTransitionEvent::Authored {
            quest_id: quest_id.clone(),
            title: title.clone(),
            dormant: !immediate,
            opening_directives,
        }];

        let mut tracked = TrackedQuest {
            blueprint,
            status: QuestLifecycleStatus::Dormant,
            authored_game_time: game_time_hours,
            activated_game_time: None,
            completed_game_time: None,
            bound_handles: HashMap::new(),
            native_slot: None,
        };

        if immediate {
            tracked.native_slot = Self::allocate_native_slot(&mut self.slot_in_use);
            Self::activate_tracked(&mut tracked, game_time_hours, &mut events);
            if matches!(tracked.status, QuestLifecycleStatus::Completed) {
                Self::release_native_slot(&mut self.slot_in_use, tracked.native_slot);
            }
        }

        if !self.quests.contains_key(&quest_id) {
            self.order.push(quest_id.clone());
        }
        self.quests.insert(quest_id, tracked);
        events
    }

    /// Binds a semantic handle tag (e.g. `"letter_coven_summons"`, `"enc_coven_leader"`,
    /// `"item_heirloom"`) to a runtime engine handle (e.g. `"0xFF000C2B"`).
    pub fn bind_handle(&mut self, tag: impl Into<String>, runtime_id: impl Into<String>) {
        let tag_str = tag.into();
        let rt_str = runtime_id.into();
        let key = tag_str.to_ascii_lowercase();
        self.global_handles.insert(key, rt_str.clone());
        for q in self.quests.values_mut() {
            q.bound_handles.insert(tag_str.clone(), rt_str.clone());
        }
    }

    /// Lists all tracked quests in registration order.
    pub fn list_quests(&self) -> Vec<&TrackedQuest> {
        self.order
            .iter()
            .filter_map(|id| self.quests.get(id))
            .collect()
    }

    /// Retrieves a single tracked quest by ID.
    pub fn get_quest(&self, quest_id: &str) -> Option<&TrackedQuest> {
        self.quests.get(quest_id)
    }

    /// Processes an inbound `GameEvent` across all non-terminal tracked quests.
    pub fn on_game_event(
        &mut self,
        event: &GameEvent,
        current_game_time: f64,
    ) -> Vec<QuestTransitionEvent> {
        let effective_time = match event {
            GameEvent::GameTimeAdvanced {
                new_game_time_hours,
            } => (*new_game_time_hours).max(current_game_time),
            GameEvent::BookOpened {
                game_time_hours, ..
            }
            | GameEvent::LocationEntered {
                game_time_hours, ..
            }
            | GameEvent::ActorDeath {
                game_time_hours, ..
            }
            | GameEvent::CrimeDetected {
                game_time_hours, ..
            }
            | GameEvent::ItemAcquired {
                game_time_hours, ..
            }
            | GameEvent::ActorArrivedAtLocation {
                game_time_hours, ..
            } => (*game_time_hours).max(current_game_time),
            _ => current_game_time,
        };

        let mut transitions = Vec::new();
        let ids: Vec<String> = self.order.clone();
        let handles_snapshot = self.global_handles.clone();

        for qid in ids {
            let Some(tracked) = self.quests.get_mut(&qid) else {
                continue;
            };
            if matches!(
                tracked.status,
                QuestLifecycleStatus::Completed | QuestLifecycleStatus::Failed { .. }
            ) {
                continue;
            }

            // 1. Check failure rules first (applies to Dormant and Active quests).
            if let Some(reason) =
                Self::check_failure(&tracked.blueprint.failure_rules, event, effective_time, &handles_snapshot)
            {
                tracked.status = QuestLifecycleStatus::Failed {
                    reason: reason.clone(),
                };
                tracked.completed_game_time = Some(effective_time);
                Self::release_native_slot(&mut self.slot_in_use, tracked.native_slot);
                transitions.push(QuestTransitionEvent::Failed {
                    quest_id: tracked.blueprint.quest_id.clone(),
                    title: tracked.blueprint.title.clone(),
                    reason,
                    outcome: tracked.blueprint.on_failure.clone(),
                });
                continue;
            }

            // 2. Dormant -> Active check.
            if matches!(tracked.status, QuestLifecycleStatus::Dormant) {
                if Self::matches_activation(
                    &tracked.blueprint.activation,
                    &tracked.blueprint.opening_directives,
                    event,
                    &handles_snapshot,
                ) {
                    if tracked.native_slot.is_none() {
                        tracked.native_slot = Self::allocate_native_slot(&mut self.slot_in_use);
                    }
                    Self::activate_tracked(tracked, effective_time, &mut transitions);
                }
                continue;
            }

            // 3. Active stage objective & DAG branch check.
            if let QuestLifecycleStatus::Active { stage_index } = tracked.status {
                let Some(stage) = tracked.blueprint.stages.get(stage_index) else {
                    continue;
                };
                // Check non-linear DAG branch edges on PlayerUtterance first (M24-4, #464).
                if !stage.branches.is_empty()
                    && let GameEvent::PlayerUtterance { text, .. } = event
                {
                    let lower = text.to_ascii_lowercase();
                    if let Some(edge) = stage
                        .branches
                        .iter()
                        .find(|b| lower.contains(&b.trigger_keyword.to_ascii_lowercase()))
                        && let Some(target_idx) = tracked
                            .blueprint
                            .stages
                            .iter()
                            .position(|s| s.stage_id == edge.next_stage_id)
                    {
                        let from_stage_id = stage.stage_id.clone();
                        let choice_label = edge.choice_label.clone();
                        let next_stage = &tracked.blueprint.stages[target_idx];
                        tracked.status = QuestLifecycleStatus::Active {
                            stage_index: target_idx,
                        };
                        transitions.push(QuestTransitionEvent::StageBranched {
                            quest_id: tracked.blueprint.quest_id.clone(),
                            title: tracked.blueprint.title.clone(),
                            from_stage_id,
                            to_stage_id: next_stage.stage_id.clone(),
                            choice_label,
                            to_stage_summary: next_stage.summary.clone(),
                            on_enter_spawns: next_stage.on_enter_spawns.clone(),
                        });
                        continue;
                    }
                }
                if Self::matches_objective(&stage.objective, event, &handles_snapshot) {
                    let from_stage_id = stage.stage_id.clone();
                    let is_terminal_stage = stage.is_terminal;
                    let next_idx = stage_index + 1;
                    if !is_terminal_stage
                        && let Some(next_stage) = tracked.blueprint.stages.get(next_idx)
                    {
                        tracked.status = QuestLifecycleStatus::Active {
                            stage_index: next_idx,
                        };
                        transitions.push(QuestTransitionEvent::StageAdvanced {
                            quest_id: tracked.blueprint.quest_id.clone(),
                            title: tracked.blueprint.title.clone(),
                            from_stage_id,
                            to_stage_id: next_stage.stage_id.clone(),
                            to_stage_summary: next_stage.summary.clone(),
                            on_enter_spawns: next_stage.on_enter_spawns.clone(),
                        });
                    } else {
                        tracked.status = QuestLifecycleStatus::Completed;
                        tracked.completed_game_time = Some(effective_time);
                        Self::release_native_slot(&mut self.slot_in_use, tracked.native_slot);
                        transitions.push(QuestTransitionEvent::Completed {
                            quest_id: tracked.blueprint.quest_id.clone(),
                            title: tracked.blueprint.title.clone(),
                            outcome: tracked.blueprint.on_success.clone(),
                        });
                    }
                }
            }
        }

        transitions
    }

    fn activate_tracked(
        tracked: &mut TrackedQuest,
        game_time_hours: f64,
        transitions: &mut Vec<QuestTransitionEvent>,
    ) {
        tracked.activated_game_time = Some(game_time_hours);
        if let Some(stage0) = tracked.blueprint.stages.first() {
            tracked.status = QuestLifecycleStatus::Active { stage_index: 0 };
            transitions.push(QuestTransitionEvent::Activated {
                quest_id: tracked.blueprint.quest_id.clone(),
                title: tracked.blueprint.title.clone(),
                stage_id: stage0.stage_id.clone(),
                stage_summary: stage0.summary.clone(),
                on_enter_spawns: stage0.on_enter_spawns.clone(),
            });
        } else {
            tracked.status = QuestLifecycleStatus::Completed;
            tracked.completed_game_time = Some(game_time_hours);
            transitions.push(QuestTransitionEvent::Completed {
                quest_id: tracked.blueprint.quest_id.clone(),
                title: tracked.blueprint.title.clone(),
                outcome: tracked.blueprint.on_success.clone(),
            });
        }
    }

    fn matches_handle(
        expected: &str,
        actual_id: &str,
        actual_name: Option<&str>,
        handles: &HashMap<String, String>,
    ) -> bool {
        if expected.is_empty() {
            return false;
        }
        if actual_id.eq_ignore_ascii_case(expected) {
            return true;
        }
        if let Some(bound) = handles.get(&expected.to_ascii_lowercase())
            && actual_id.eq_ignore_ascii_case(bound)
        {
            return true;
        }
        if let Some(name) = actual_name
            && !name.is_empty()
            && name.eq_ignore_ascii_case(expected)
        {
            return true;
        }
        false
    }

    fn matches_activation(
        trigger: &QuestActivationTrigger,
        opening_directives: &[GameDirective],
        event: &GameEvent,
        handles: &HashMap<String, String>,
    ) -> bool {
        match (trigger, event) {
            (QuestActivationTrigger::Immediate, _) => true,
            (
                QuestActivationTrigger::OnReadLetter { letter_id },
                GameEvent::BookOpened {
                    form_id, title, ..
                },
            ) => {
                if Self::matches_handle(letter_id, form_id, Some(title.as_str()), handles) {
                    return true;
                }
                // Also match if any opening DeliverContract matches `letter_id` and its title matches `BookOpened::title`.
                for d in opening_directives {
                    if let GameDirective::DeliverContract {
                        quest_id,
                        title: contract_title,
                        ..
                    } = d
                        && quest_id.eq_ignore_ascii_case(letter_id)
                        && contract_title.eq_ignore_ascii_case(title)
                    {
                        return true;
                    }
                }
                false
            }
            (
                QuestActivationTrigger::OnTalkToNpc {
                    npc_id,
                    location_id,
                },
                GameEvent::DialogueStarted {
                    npc_id: actual_id,
                    npc_name,
                    scene,
                }
                | GameEvent::NpcActivated {
                    npc_id: actual_id,
                    npc_name,
                    scene,
                },
            ) => {
                let loc_ok = location_id
                    .as_deref()
                    .map(|l| scene.location_id.eq_ignore_ascii_case(l))
                    .unwrap_or(true);
                loc_ok && Self::matches_handle(npc_id, actual_id, Some(npc_name.as_str()), handles)
            }
            (
                QuestActivationTrigger::OnTalkToNpc {
                    npc_id,
                    location_id,
                },
                GameEvent::PlayerUtterance {
                    npc_id: actual_id,
                    scene,
                    ..
                },
            ) => {
                let loc_ok = location_id
                    .as_deref()
                    .map(|l| scene.location_id.eq_ignore_ascii_case(l))
                    .unwrap_or(true);
                loc_ok && Self::matches_handle(npc_id, actual_id, None, handles)
            }
            (
                QuestActivationTrigger::OnEnterLocation { location_id },
                GameEvent::LocationEntered {
                    location_id: actual_loc,
                    ..
                },
            ) => actual_loc.eq_ignore_ascii_case(location_id),
            (
                QuestActivationTrigger::OnAcquireItem { item_id },
                GameEvent::ItemAcquired {
                    actor_id,
                    item_id: actual_id,
                    item_name,
                    ..
                },
            ) => {
                actor_id.eq_ignore_ascii_case("player")
                    && Self::matches_handle(item_id, actual_id, Some(item_name.as_str()), handles)
            }
            _ => false,
        }
    }

    fn matches_objective(
        objective: &QuestObjectiveRule,
        event: &GameEvent,
        handles: &HashMap<String, String>,
    ) -> bool {
        match (objective, event) {
            (
                QuestObjectiveRule::KillTarget {
                    target_tag,
                    target_name,
                },
                GameEvent::ActorDeath {
                    victim_id,
                    victim_name,
                    ..
                },
            ) => {
                Self::matches_handle(target_tag, victim_id, Some(victim_name.as_str()), handles)
                    || victim_name.eq_ignore_ascii_case(target_name)
            }
            (
                QuestObjectiveRule::TalkToNpc {
                    npc_id,
                    npc_name,
                    location_id,
                },
                GameEvent::DialogueStarted {
                    npc_id: actual_id,
                    npc_name: actual_name,
                    scene,
                }
                | GameEvent::NpcActivated {
                    npc_id: actual_id,
                    npc_name: actual_name,
                    scene,
                },
            ) => {
                let loc_ok = location_id
                    .as_deref()
                    .map(|l| scene.location_id.eq_ignore_ascii_case(l))
                    .unwrap_or(true);
                loc_ok
                    && (Self::matches_handle(
                        npc_id,
                        actual_id,
                        Some(actual_name.as_str()),
                        handles,
                    ) || actual_name.eq_ignore_ascii_case(npc_name))
            }
            (
                QuestObjectiveRule::TalkToNpc {
                    npc_id,
                    location_id,
                    ..
                },
                GameEvent::PlayerUtterance {
                    npc_id: actual_id,
                    scene,
                    ..
                },
            ) => {
                let loc_ok = location_id
                    .as_deref()
                    .map(|l| scene.location_id.eq_ignore_ascii_case(l))
                    .unwrap_or(true);
                loc_ok && Self::matches_handle(npc_id, actual_id, None, handles)
            }
            (
                QuestObjectiveRule::ReadLetter { letter_id },
                GameEvent::BookOpened {
                    form_id, title, ..
                },
            ) => Self::matches_handle(letter_id, form_id, Some(title.as_str()), handles),
            (
                QuestObjectiveRule::AcquireItem {
                    item_tag,
                    item_name,
                },
                GameEvent::ItemAcquired {
                    actor_id,
                    item_id,
                    item_name: actual_name,
                    ..
                },
            ) => {
                actor_id.eq_ignore_ascii_case("player")
                    && (Self::matches_handle(item_tag, item_id, Some(actual_name.as_str()), handles)
                        || actual_name.eq_ignore_ascii_case(item_name))
            }
            (
                QuestObjectiveRule::DeliverItem {
                    recipient_npc_id,
                    recipient_name,
                    ..
                },
                GameEvent::DialogueStarted {
                    npc_id,
                    npc_name,
                    ..
                }
                | GameEvent::NpcActivated {
                    npc_id,
                    npc_name,
                    ..
                },
            ) => {
                Self::matches_handle(recipient_npc_id, npc_id, Some(npc_name.as_str()), handles)
                    || npc_name.eq_ignore_ascii_case(recipient_name)
            }
            (
                QuestObjectiveRule::DeliverItem {
                    item_tag,
                    recipient_npc_id,
                    ..
                },
                GameEvent::ItemAcquired {
                    actor_id,
                    item_id,
                    item_name,
                    ..
                },
            ) => {
                Self::matches_handle(recipient_npc_id, actor_id, None, handles)
                    && Self::matches_handle(item_tag, item_id, Some(item_name.as_str()), handles)
            }
            (
                QuestObjectiveRule::VisitLocation { location_id },
                GameEvent::LocationEntered {
                    location_id: actual_loc,
                    ..
                },
            ) => actual_loc.eq_ignore_ascii_case(location_id),
            (
                QuestObjectiveRule::EscortToLocation {
                    actor_tag,
                    actor_name,
                    destination_location_id,
                },
                GameEvent::ActorArrivedAtLocation {
                    actor_id,
                    actor_name: actual_name,
                    location_id: actual_loc,
                    ..
                },
            ) => {
                actual_loc.eq_ignore_ascii_case(destination_location_id)
                    && (Self::matches_handle(
                        actor_tag,
                        actor_id,
                        Some(actual_name.as_str()),
                        handles,
                    ) || actual_name.eq_ignore_ascii_case(actor_name))
            }
            (
                QuestObjectiveRule::ClearSkirmish {
                    skirmish_tag,
                    location_id,
                },
                GameEvent::ActorDeath {
                    victim_id,
                    victim_name,
                    location_id: actual_loc,
                    ..
                },
            ) => {
                actual_loc.eq_ignore_ascii_case(location_id)
                    || Self::matches_handle(
                        skirmish_tag,
                        victim_id,
                        Some(victim_name.as_str()),
                        handles,
                    )
            }
            _ => false,
        }
    }

    fn check_failure(
        rules: &[QuestFailureRule],
        event: &GameEvent,
        effective_time: f64,
        handles: &HashMap<String, String>,
    ) -> Option<String> {
        for rule in rules {
            match rule {
                QuestFailureRule::NpcDied { npc_tag, npc_name } => {
                    if let GameEvent::ActorDeath {
                        victim_id,
                        victim_name,
                        ..
                    } = event
                        && (Self::matches_handle(
                            npc_tag,
                            victim_id,
                            Some(victim_name.as_str()),
                            handles,
                        ) || victim_name.eq_ignore_ascii_case(npc_name))
                    {
                        return Some(format!("Protected NPC {npc_name} was killed"));
                    }
                }
                QuestFailureRule::TimeExpired { deadline_hours } => {
                    if effective_time >= *deadline_hours {
                        return Some(format!(
                            "Quest deadline ({deadline_hours:.1}h) expired at {effective_time:.1}h"
                        ));
                    }
                }
                QuestFailureRule::CrimeCommittedIn { location_id } => {
                    if let GameEvent::CrimeDetected {
                        actor_id,
                        crime_kind,
                        location_id: actual_loc,
                        witnesses,
                        ..
                    } = event
                        && actor_id.eq_ignore_ascii_case("player")
                        && !witnesses.is_empty()
                        && actual_loc.eq_ignore_ascii_case(location_id)
                    {
                        return Some(format!(
                            "Player caught committing {crime_kind} in {location_id}"
                        ));
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SceneContext;
    use consequence_engine::{QuestStageSpec};

    fn sample_blueprint(activation: QuestActivationTrigger) -> QuestBlueprint {
        QuestBlueprint {
            quest_id: "q_bandit_hunt".into(),
            title: "Hunt the Riverwood Bandit".into(),
            summary: "Clear out the bandit leader threatening Riverwood.".into(),
            issuer_npc_id: Some("0x00013478".into()),
            issuer_name: "Proventus Avenicci".into(),
            location_id: "riverwood".into(),
            activation,
            opening_directives: vec![GameDirective::DeliverContract {
                quest_id: "letter_bandit_hunt".into(),
                sender: "Proventus Avenicci".into(),
                title: "Urgent Contract: Riverwood".into(),
                body: "Read this sealed order to accept the hunt.".into(),
                target_location_id: "riverwood".into(),
                reward_currency: 300,

                arc_id: None,

                part_number: 1,
            }],
            stages: vec![
                QuestStageSpec {
                    stage_id: "s1_travel".into(),
                    summary: "Travel to Riverwood".into(),
                    objective: QuestObjectiveRule::VisitLocation {
                        location_id: "riverwood".into(),
                    },
                    on_enter_spawns: vec![GameDirective::SpawnActors {
                        encounter_id: "enc_bandit_chief".into(),
                        archetype_id: "bandit".into(),
                        count: 1,
                        custom_name: Some("Ironjaw".into()),
                        location_id: "riverwood".into(),
                        hostile_to_player: true,
                        faction_tag: Some("bandit".into()),
                    }],
                    branches: vec![],
                    is_terminal: false,
                },
                QuestStageSpec {
                    stage_id: "s2_kill".into(),
                    summary: "Slay Ironjaw".into(),
                    objective: QuestObjectiveRule::KillTarget {
                        target_tag: "enc_bandit_chief".into(),
                        target_name: "Ironjaw".into(),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: false,
                },
                QuestStageSpec {
                    stage_id: "s3_report".into(),
                    summary: "Report back to Proventus Avenicci".into(),
                    objective: QuestObjectiveRule::TalkToNpc {
                        npc_id: "0x00013478".into(),
                        npc_name: "Proventus Avenicci".into(),
                        location_id: Some("whiterun".into()),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: true,
                },
            ],
            failure_rules: vec![
                QuestFailureRule::NpcDied {
                    npc_tag: "0x00013478".into(),
                    npc_name: "Proventus Avenicci".into(),
                },
                QuestFailureRule::TimeExpired {
                    deadline_hours: 100.0,
                },
                QuestFailureRule::CrimeCommittedIn {
                    location_id: "whiterun".into(),
                },
            ],
            on_success: QuestOutcomeSpec {
                reward_currency: 300,
                reward_item_tag: None,
                reputation_delta: 15.0,
                aftermath_summary: "Riverwood is safe after Ironjaw's defeat.".into(),
                reward_directives: vec![],
            },
            on_failure: QuestOutcomeSpec {
                reward_currency: 0,
                reward_item_tag: None,
                reputation_delta: -10.0,
                aftermath_summary: "The Riverwood bandit contract failed.".into(),
                reward_directives: vec![],
            },
            source_quest_id: None,
        }
    }

    #[test]
    fn immediate_multistage_quest_progression_to_completed() {
        let mut engine = QuestLifecycleEngine::new();
        let evs = engine.register_quest(sample_blueprint(QuestActivationTrigger::Immediate), 10.0);
        assert_eq!(evs.len(), 2);
        assert!(matches!(
            &evs[0],
            QuestTransitionEvent::Authored { dormant: false, .. }
        ));
        assert!(matches!(
            &evs[1],
            QuestTransitionEvent::Activated {
                stage_id,
                on_enter_spawns,
                ..
            } if stage_id == "s1_travel" && on_enter_spawns.len() == 1
        ));

        // Bind spawned bandit FormID to semantic tag.
        engine.bind_handle("enc_bandit_chief", "0xFF000999");

        // Stage 1: VisitLocation -> advances to Stage 2
        let evs = engine.on_game_event(
            &GameEvent::LocationEntered {
                location_id: "riverwood".into(),
                game_time_hours: 14.0,
            },
            14.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::StageAdvanced {
                from_stage_id,
                to_stage_id,
                ..
            }] if from_stage_id == "s1_travel" && to_stage_id == "s2_kill"
        ));

        // Stage 2: KillTarget matched by bound runtime FormID -> advances to Stage 3
        let evs = engine.on_game_event(
            &GameEvent::ActorDeath {
                killer_id: "player".into(),
                victim_id: "0xFF000999".into(),
                victim_name: "Bandit".into(),
                location_id: "riverwood".into(),
                game_time_hours: 15.0,
                witnesses: vec![],
            },
            15.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::StageAdvanced { to_stage_id, .. }] if to_stage_id == "s3_report"
        ));

        // Stage 3: TalkToNpc -> Completed with reward outcome
        let evs = engine.on_game_event(
            &GameEvent::DialogueStarted {
                npc_id: "0x00013478".into(),
                npc_name: "Proventus Avenicci".into(),
                scene: SceneContext {
                    location_id: "whiterun".into(),
                    game_time_hours: 18.0,
                    weather: None,
                    player_activity: None,
                    npc_activity: None,
                    nearby_npcs: vec![],
                    nearby_items: vec![],
                },
            },
            18.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::Completed { outcome, .. }] if outcome.reward_currency == 300
        ));
        assert_eq!(
            engine.get_quest("q_bandit_hunt").unwrap().status,
            QuestLifecycleStatus::Completed
        );
    }

    #[test]
    fn on_read_letter_stays_dormant_on_unrelated_book_and_activates_on_matching_letter() {
        let mut engine = QuestLifecycleEngine::new();
        let evs = engine.register_quest(
            sample_blueprint(QuestActivationTrigger::OnReadLetter {
                letter_id: "letter_bandit_hunt".into(),
            }),
            20.0,
        );
        assert_eq!(evs.len(), 1);
        assert!(matches!(
            &evs[0],
            QuestTransitionEvent::Authored { dormant: true, .. }
        ));
        assert_eq!(
            engine.get_quest("q_bandit_hunt").unwrap().status,
            QuestLifecycleStatus::Dormant
        );

        engine.bind_handle("letter_bandit_hunt", "0xFF000C2B");

        // Unrelated book -> stays Dormant
        let evs = engine.on_game_event(
            &GameEvent::BookOpened {
                form_id: "0x0001AFC8".into(),
                title: "The Lusty Argonian Maid".into(),
                is_custom_courier_note: false,
                game_time_hours: 21.0,
            },
            21.0,
        );
        assert!(evs.is_empty());
        assert_eq!(
            engine.get_quest("q_bandit_hunt").unwrap().status,
            QuestLifecycleStatus::Dormant
        );

        // Matching courier note -> Activates Stage 1!
        let evs = engine.on_game_event(
            &GameEvent::BookOpened {
                form_id: "0xFF000C2B".into(),
                title: "Urgent Contract: Riverwood".into(),
                is_custom_courier_note: true,
                game_time_hours: 22.0,
            },
            22.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::Activated { stage_id, .. }] if stage_id == "s1_travel"
        ));
        assert_eq!(
            engine.get_quest("q_bandit_hunt").unwrap().status,
            QuestLifecycleStatus::Active { stage_index: 0 }
        );
    }

    #[test]
    fn deferred_activation_triggers_talk_location_and_item() {
        let mut engine = QuestLifecycleEngine::new();

        // 1. OnTalkToNpc
        let mut q_talk = sample_blueprint(QuestActivationTrigger::OnTalkToNpc {
            npc_id: "0x00013478".into(),
            location_id: Some("whiterun".into()),
        });
        q_talk.quest_id = "q_talk".into();
        engine.register_quest(q_talk, 10.0);

        // 2. OnEnterLocation
        let mut q_loc = sample_blueprint(QuestActivationTrigger::OnEnterLocation {
            location_id: "falkreath".into(),
        });
        q_loc.quest_id = "q_loc".into();
        engine.register_quest(q_loc, 10.0);

        // 3. OnAcquireItem
        let mut q_item = sample_blueprint(QuestActivationTrigger::OnAcquireItem {
            item_id: "item_ancient_seal".into(),
        });
        q_item.quest_id = "q_item".into();
        engine.register_quest(q_item, 10.0);
        engine.bind_handle("item_ancient_seal", "0xFF000777");

        let evs = engine.on_game_event(
            &GameEvent::DialogueStarted {
                npc_id: "0x00013478".into(),
                npc_name: "Proventus Avenicci".into(),
                scene: SceneContext {
                    location_id: "whiterun".into(),
                    game_time_hours: 11.0,
                    weather: None,
                    player_activity: None,
                    npc_activity: None,
                    nearby_npcs: vec![],
                    nearby_items: vec![],
                },
            },
            11.0,
        );
        assert!(evs.iter().any(|e| matches!(e, QuestTransitionEvent::Activated { quest_id, .. } if quest_id == "q_talk")));

        let evs = engine.on_game_event(
            &GameEvent::LocationEntered {
                location_id: "falkreath".into(),
                game_time_hours: 12.0,
            },
            12.0,
        );
        assert!(evs.iter().any(|e| matches!(e, QuestTransitionEvent::Activated { quest_id, .. } if quest_id == "q_loc")));

        let evs = engine.on_game_event(
            &GameEvent::ItemAcquired {
                actor_id: "player".into(),
                item_id: "0xFF000777".into(),
                item_name: "Ancient Seal".into(),
                count: 1,
                location_id: "falkreath".into(),
                game_time_hours: 13.0,
            },
            13.0,
        );
        assert!(evs.iter().any(|e| matches!(e, QuestTransitionEvent::Activated { quest_id, .. } if quest_id == "q_item")));
    }

    #[test]
    fn failure_rules_npc_died_time_expired_and_crime_committed() {
        // 1. NpcDied
        let mut e1 = QuestLifecycleEngine::new();
        e1.register_quest(sample_blueprint(QuestActivationTrigger::Immediate), 10.0);
        let evs = e1.on_game_event(
            &GameEvent::ActorDeath {
                killer_id: "player".into(),
                victim_id: "0x00013478".into(),
                victim_name: "Proventus Avenicci".into(),
                location_id: "whiterun".into(),
                game_time_hours: 12.0,
                witnesses: vec![],
            },
            12.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::Failed { reason, .. }] if reason.contains("Proventus Avenicci")
        ));

        // 2. TimeExpired
        let mut e2 = QuestLifecycleEngine::new();
        e2.register_quest(sample_blueprint(QuestActivationTrigger::Immediate), 10.0);
        let evs = e2.on_game_event(
            &GameEvent::GameTimeAdvanced {
                new_game_time_hours: 105.0,
            },
            105.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::Failed { reason, .. }] if reason.contains("deadline")
        ));

        // 3. CrimeCommittedIn
        let mut e3 = QuestLifecycleEngine::new();
        e3.register_quest(sample_blueprint(QuestActivationTrigger::Immediate), 10.0);
        let evs = e3.on_game_event(
            &GameEvent::CrimeDetected {
                actor_id: "player".into(),
                crime_kind: "theft".into(),
                location_id: "whiterun".into(),
                game_time_hours: 20.0,
                witnesses: vec!["0x0003707B".into()],
                reputation_delta: -25.0,
            },
            20.0,
        );
        assert!(matches!(
            evs.as_slice(),
            [QuestTransitionEvent::Failed { reason, .. }] if reason.contains("theft")
        ));
    }
}
