use crate::model::EntityId;
use crate::protocol::{GameCommand, GameEvent};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Portable, game-agnostic dynamic quest patterns driven by AI NPC agents (DEV-6 / journal#113, #119).
/// Completely decoupled from `KnowledgeGraphPort` — operates purely at the event-driven game execution layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestTemplateKind {
    KillTarget {
        target_base_form_id: String,
        target_name: String,
        #[serde(default = "default_kill_distance")]
        distance_meters: f32,
        #[serde(default = "default_true")]
        hostile: bool,
    },
    StealItem {
        item_base_form_id: String,
        item_name: String,
        #[serde(default)]
        owner_npc_id: Option<EntityId>,
    },
    PersuadeNpc {
        target_npc_id: EntityId,
        target_npc_name: String,
        #[serde(default)]
        required_keywords: Vec<String>,
    },
    FetchItem {
        item_base_form_id: String,
        item_name: String,
        #[serde(default = "default_count_one")]
        count: u32,
    },
    DeliverNote {
        recipient_npc_id: EntityId,
        recipient_name: String,
        note_title: String,
        note_body: String,
        target_location_id: EntityId,
    },
}

fn default_kill_distance() -> f32 {
    8.0
}

fn default_true() -> bool {
    true
}

fn default_count_one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestTemplateRequest {
    #[serde(default)]
    pub quest_id: Option<String>,
    pub giver_npc_id: EntityId,
    pub giver_name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reward_gold: i32,
    pub template: QuestTemplateKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateQuestStatus {
    Active,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTemplateQuest {
    pub quest_id: String,
    pub giver_npc_id: EntityId,
    pub giver_name: String,
    pub title: String,
    pub description: String,
    pub reward_gold: i32,
    pub template: QuestTemplateKind,
    pub status: TemplateQuestStatus,
    pub spawn_request_id: Option<String>,
    pub bound_target_form_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "transition", rename_all = "snake_case")]
pub enum QuestTransition {
    TargetBound {
        quest_id: String,
        form_id: String,
    },
    Completed {
        quest_id: String,
        title: String,
        reward_gold: i32,
    },
}

/// In-memory reactive quest engine for template-based AI quests (decoupled from KG).
#[derive(Debug, Default)]
pub struct QuestTemplateEngine {
    quests: Vec<ActiveTemplateQuest>,
}

impl QuestTemplateEngine {
    pub fn new() -> Self {
        Self { quests: Vec::new() }
    }

    pub fn list_quests(&self) -> Vec<ActiveTemplateQuest> {
        self.quests.clone()
    }

    pub fn start_quest(
        &mut self,
        req: QuestTemplateRequest,
    ) -> (ActiveTemplateQuest, Vec<GameCommand>) {
        let quest_id = req
            .quest_id
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("tq_{}", Uuid::new_v4().simple()));
        let mut cmds = Vec::new();
        let mut spawn_request_id: Option<String> = None;

        cmds.push(GameCommand::ShowNotification {
            text: format!("Quest Started: {}", req.title),
        });

        match &req.template {
            QuestTemplateKind::KillTarget {
                target_base_form_id,
                target_name,
                distance_meters,
                hostile,
            } => {
                let spawn_req = format!("qspawn_{}", Uuid::new_v4().simple());
                spawn_request_id = Some(spawn_req.clone());
                cmds.push(GameCommand::SpawnActor {
                    request_id: spawn_req,
                    base_form_id: target_base_form_id.clone(),
                    near_actor_id: "player".to_string(),
                    distance_meters: *distance_meters,
                    count: 1,
                    hostile: *hostile,
                    custom_name: Some(target_name.clone()),
                });
            }
            QuestTemplateKind::StealItem {
                item_base_form_id, ..
            } => {
                let spawn_req = format!("qspawn_{}", Uuid::new_v4().simple());
                spawn_request_id = Some(spawn_req.clone());
                cmds.push(GameCommand::SpawnItem {
                    request_id: spawn_req,
                    base_form_id: item_base_form_id.clone(),
                    target_actor_id: None,
                    near_actor_id: "player".to_string(),
                    count: 1,
                });
            }
            QuestTemplateKind::FetchItem {
                item_base_form_id,
                count,
                ..
            } => {
                let spawn_req = format!("qspawn_{}", Uuid::new_v4().simple());
                spawn_request_id = Some(spawn_req.clone());
                cmds.push(GameCommand::SpawnItem {
                    request_id: spawn_req,
                    base_form_id: item_base_form_id.clone(),
                    target_actor_id: None,
                    near_actor_id: "player".to_string(),
                    count: *count,
                });
            }
            QuestTemplateKind::DeliverNote {
                note_title,
                note_body,
                target_location_id,
                ..
            } => {
                let courier_req = format!("qcourier_{}", Uuid::new_v4().simple());
                spawn_request_id = Some(courier_req.clone());
                cmds.push(GameCommand::SpawnCourierNote {
                    request_id: Some(courier_req),
                    quest_id: quest_id.clone(),
                    sender: req.giver_name.clone(),
                    title: note_title.clone(),
                    body: note_body.clone(),
                    target_location_id: target_location_id.clone(),
                });
            }
            QuestTemplateKind::PersuadeNpc { .. } => {
                // Targets an existing NPC — no world spawn required.
            }
        }

        let active = ActiveTemplateQuest {
            quest_id,
            giver_npc_id: req.giver_npc_id,
            giver_name: req.giver_name,
            title: req.title,
            description: req.description,
            reward_gold: req.reward_gold,
            template: req.template,
            status: TemplateQuestStatus::Active,
            spawn_request_id,
            bound_target_form_id: None,
        };
        self.quests.push(active.clone());
        (active, cmds)
    }

    pub fn on_game_event(&mut self, ev: &GameEvent) -> Vec<(QuestTransition, Vec<GameCommand>)> {
        let mut transitions = Vec::new();

        for quest in &mut self.quests {
            if quest.status != TemplateQuestStatus::Active {
                continue;
            }

            // 1. Bind spawned FormID from CommandAck
            if let GameEvent::CommandAck {
                request_id,
                success: true,
                data,
                ..
            } = ev
                && quest.spawn_request_id.as_deref() == Some(request_id.as_str())
                && let Some(fid) = data.get("form_id").and_then(|v| v.as_str())
                && !fid.is_empty()
            {
                quest.bound_target_form_id = Some(fid.to_string());
                transitions.push((
                    QuestTransition::TargetBound {
                        quest_id: quest.quest_id.clone(),
                        form_id: fid.to_string(),
                    },
                    Vec::new(),
                ));
                continue;
            }

            // 2. Check completion conditions per template pattern
            let completed = match (&quest.template, ev) {
                (
                    QuestTemplateKind::KillTarget {
                        target_base_form_id,
                        ..
                    },
                    GameEvent::ActorDeath { victim_id, .. },
                ) => {
                    quest.bound_target_form_id.as_deref() == Some(victim_id.as_str())
                        || victim_id.eq_ignore_ascii_case(target_base_form_id)
                }
                (
                    QuestTemplateKind::StealItem { .. },
                    GameEvent::CrimeDetected { crime_kind, .. },
                ) => {
                    let ct = crime_kind.to_lowercase();
                    ct.contains("theft") || ct.contains("steal") || ct.contains("pickpocket")
                }
                (
                    QuestTemplateKind::FetchItem {
                        item_base_form_id, ..
                    },
                    GameEvent::PlayerConsentResult {
                        npc_id,
                        accepted: true,
                        item_form_id,
                        ..
                    },
                ) => {
                    npc_id == &quest.giver_npc_id
                        && item_form_id.eq_ignore_ascii_case(item_base_form_id)
                }
                (
                    QuestTemplateKind::FetchItem {
                        item_base_form_id,
                        item_name,
                        ..
                    },
                    GameEvent::WorldEventOccurred(we),
                ) => {
                    we.summary.contains(item_base_form_id)
                        || we.summary.to_lowercase().contains(&item_name.to_lowercase())
                }
                (
                    QuestTemplateKind::PersuadeNpc {
                        target_npc_id,
                        required_keywords,
                        ..
                    },
                    GameEvent::PlayerUtterance { npc_id, text, .. },
                ) => {
                    if npc_id != target_npc_id {
                        false
                    } else if required_keywords.is_empty() {
                        true
                    } else {
                        let lower = text.to_lowercase();
                        required_keywords
                            .iter()
                            .any(|kw| lower.contains(&kw.to_lowercase()))
                    }
                }
                (
                    QuestTemplateKind::DeliverNote {
                        recipient_npc_id, ..
                    },
                    GameEvent::PlayerUtterance { npc_id, .. },
                ) => npc_id == recipient_npc_id,
                (
                    QuestTemplateKind::DeliverNote {
                        target_location_id, ..
                    },
                    GameEvent::LocationEntered { location_id, .. },
                ) => location_id == target_location_id,
                _ => false,
            };

            if completed {
                quest.status = TemplateQuestStatus::Completed;
                let mut cmds = vec![GameCommand::ShowNotification {
                    text: format!("Quest Completed: {}", quest.title),
                }];
                if quest.reward_gold > 0 {
                    cmds.push(GameCommand::TransferCurrency {
                        request_id: format!("qrew_{}", Uuid::new_v4().simple()),
                        npc_id: quest.giver_npc_id.clone(),
                        npc_name: quest.giver_name.clone(),
                        amount: quest.reward_gold,
                        direction: "npc_to_player".to_string(),
                    });
                }
                transitions.push((
                    QuestTransition::Completed {
                        quest_id: quest.quest_id.clone(),
                        title: quest.title.clone(),
                        reward_gold: quest.reward_gold,
                    },
                    cmds,
                ));
            }
        }

        transitions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::InputMode;

    #[test]
    fn all_five_quest_templates_spawn_bind_complete_and_dispatch_gold_reward() {
        let mut engine = QuestTemplateEngine::new();

        // 1. KillTarget: spawns actor -> binds FormID on CommandAck -> completes on ActorDeath -> rewards gold
        let (q_kill, cmds_kill) = engine.start_quest(QuestTemplateRequest {
            quest_id: Some("q_kill_1".into()),
            giver_npc_id: "0x0001A66A".into(),
            giver_name: "Amren".into(),
            title: "Clear the Bandit Scout".into(),
            description: "Eliminate the bandit scouting Whiterun.".into(),
            reward_gold: 200,
            template: QuestTemplateKind::KillTarget {
                target_base_form_id: "0x00039D5E".into(),
                target_name: "Bandit Scout".into(),
                distance_meters: 10.0,
                hostile: true,
            },
        });
        assert_eq!(cmds_kill.len(), 2);
        assert!(matches!(cmds_kill[1], GameCommand::SpawnActor { .. }));
        let spawn_req_id = q_kill.spawn_request_id.clone().unwrap();

        let bind_res = engine.on_game_event(&GameEvent::CommandAck {
            request_id: spawn_req_id,
            command: "spawn_actor".into(),
            success: true,
            detail: "ok".into(),
            data: serde_json::json!({ "form_id": "0xFF001122" }),
        });
        assert!(matches!(
            bind_res.as_slice(),
            [(QuestTransition::TargetBound { form_id, .. }, _)] if form_id == "0xFF001122"
        ));

        let kill_res = engine.on_game_event(&GameEvent::ActorDeath {
            victim_id: "0xFF001122".into(),
            victim_name: "Bandit Scout".into(),
            killer_id: "player".into(),
            location_id: "whiterun".into(),
            game_time_hours: 31.5,
            witnesses: vec![],
        });
        assert_eq!(kill_res.len(), 1);
        assert!(matches!(
            &kill_res[0].0,
            QuestTransition::Completed { reward_gold: 200, .. }
        ));
        assert!(matches!(
            &kill_res[0].1[1],
            GameCommand::TransferCurrency { amount: 200, direction, .. } if direction == "npc_to_player"
        ));

        // 2. StealItem: spawns item -> completes on theft CrimeDetected
        let (_, cmds_steal) = engine.start_quest(QuestTemplateRequest {
            quest_id: Some("q_steal_1".into()),
            giver_npc_id: "0x0001A66A".into(),
            giver_name: "Amren".into(),
            title: "Pilfer the Ledger".into(),
            description: "".into(),
            reward_gold: 120,
            template: QuestTemplateKind::StealItem {
                item_base_form_id: "0x00064B3D".into(),
                item_name: "Sweetroll".into(),
                owner_npc_id: None,
            },
        });
        assert!(matches!(cmds_steal[1], GameCommand::SpawnItem { .. }));
        let steal_res = engine.on_game_event(&GameEvent::CrimeDetected {
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            crime_kind: "theft".into(),
            game_time_hours: 31.6,
            witnesses: vec![],
            reputation_delta: -5.0,
        });
        assert_eq!(steal_res.len(), 1);

        // 3. PersuadeNpc: completes when PlayerUtterance to target contains keyword
        let (_, cmds_persuade) = engine.start_quest(QuestTemplateRequest {
            quest_id: Some("q_persuade_1".into()),
            giver_npc_id: "0x0001A66A".into(),
            giver_name: "Amren".into(),
            title: "Convince Brenuin".into(),
            description: "".into(),
            reward_gold: 75,
            template: QuestTemplateKind::PersuadeNpc {
                target_npc_id: "0x0002C90F".into(),
                target_npc_name: "Brenuin".into(),
                required_keywords: vec!["truce".into(), "gold".into()],
            },
        });
        assert_eq!(cmds_persuade.len(), 1);
        let persuade_res = engine.on_game_event(&GameEvent::PlayerUtterance {
            npc_id: "0x0002C90F".into(),
            text: "Let us call a truce.".into(),
            mode: InputMode::Speech,
            scene: crate::model::SceneContext {
                location_id: "whiterun".into(),
                weather: Some("clear".into()),
                game_time_hours: 31.7,
                nearby_npcs: vec!["0x0002C90F".into()],
                player_activity: None,
                npc_activity: None,
                nearby_items: vec![],
            },
        });
        assert_eq!(persuade_res.len(), 1);

        // 4. FetchItem: spawns item -> completes when player accepts consent handoff to giver
        let (_, cmds_fetch) = engine.start_quest(QuestTemplateRequest {
            quest_id: Some("q_fetch_1".into()),
            giver_npc_id: "0x0001A66A".into(),
            giver_name: "Amren".into(),
            title: "Bring a Sweetroll".into(),
            description: "".into(),
            reward_gold: 50,
            template: QuestTemplateKind::FetchItem {
                item_base_form_id: "0x00064B3D".into(),
                item_name: "Sweetroll".into(),
                count: 1,
            },
        });
        assert!(matches!(cmds_fetch[1], GameCommand::SpawnItem { .. }));
        let fetch_res = engine.on_game_event(&GameEvent::PlayerConsentResult {
            request_id: "req_handoff_1".into(),
            npc_id: "0x0001A66A".into(),
            accepted: true,
            item_form_id: "0x00064B3D".into(),
            amount: 1,
        });
        assert_eq!(fetch_res.len(), 1);

        // 5. DeliverNote: dispatches SpawnCourierNote -> completes on LocationEntered
        let (_, cmds_deliver) = engine.start_quest(QuestTemplateRequest {
            quest_id: Some("q_deliver_1".into()),
            giver_npc_id: "0x0001A66A".into(),
            giver_name: "Amren".into(),
            title: "Deliver Dispatch to Riverwood".into(),
            description: "".into(),
            reward_gold: 100,
            template: QuestTemplateKind::DeliverNote {
                recipient_npc_id: "alvor".into(),
                recipient_name: "Alvor".into(),
                note_title: "Whiterun Dispatch".into(),
                note_body: "Send iron ingots.".into(),
                target_location_id: "riverwood".into(),
            },
        });
        assert!(matches!(cmds_deliver[1], GameCommand::SpawnCourierNote { .. }));
        let deliver_res = engine.on_game_event(&GameEvent::LocationEntered {
            location_id: "riverwood".into(),
            game_time_hours: 32.5,
        });
        assert_eq!(deliver_res.len(), 1);
    }
}
