use crate::model::{CommitId, EntityId, SceneContext, VoiceProfile, WorldEvent};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    Speech,
    Interact,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum GameEvent {
    SessionNewGame {
        game_id: String,
        world_pack: String,
    },
    SessionSave {
        save_name: String,
        game_time_hours: f64,
    },
    SessionLoad {
        commit_id: CommitId,
        save_name: String,
    },
    DialogueStarted {
        npc_id: EntityId,
        npc_name: String,
        scene: SceneContext,
    },
    NpcActivated {
        npc_id: EntityId,
        npc_name: String,
        scene: SceneContext,
    },
    WorldEventOccurred(WorldEvent),
    GameTimeAdvanced {
        new_game_time_hours: f64,
    },
    PlayerUtterance {
        npc_id: EntityId,
        text: String,
        mode: InputMode,
        scene: SceneContext,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum GameCommand {
    SaveCommitAck {
        commit_id: CommitId,
        save_name: String,
    },
    NpcSpeak {
        npc_id: EntityId,
        text: String,
        audio_path: Option<String>,
        duration_ms: u64,
        voice_profile: Option<VoiceProfile>,
    },
    ExecuteWorldAction {
        request_id: String,
        npc_id: EntityId,
        tool_name: String,
        args: serde_json::Value,
    },
    ConsoleNotice {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub id: String,
    pub ts_game: f64,
    pub body: T,
}

impl<T> Envelope<T> {
    pub fn new(ts_game: f64, body: T) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            ts_game,
            body,
        }
    }
}
