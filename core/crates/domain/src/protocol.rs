use crate::model::{
    AftermathSpawnSpec, CommitId, EntityId, SceneContext, VoiceProfile, WorldEvent,
};
use crate::perception::NpcLiveAwareness;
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
    LocationEntered {
        location_id: EntityId,
        game_time_hours: f64,
    },
    SimulationTick {
        player_location: EntityId,
        game_time_hours: f64,
        seed: u64,
    },
    CombatHit {
        attacker_id: EntityId,
        target_id: EntityId,
        location_id: EntityId,
        game_time_hours: f64,
        #[serde(default)]
        witnesses: Vec<EntityId>,
    },
    ActorDeath {
        killer_id: EntityId,
        victim_id: EntityId,
        victim_name: String,
        location_id: EntityId,
        game_time_hours: f64,
        #[serde(default)]
        witnesses: Vec<EntityId>,
    },
    PlayerDied {
        killer_id: EntityId,
        location_id: EntityId,
        game_time_hours: f64,
    },
    CrimeDetected {
        actor_id: EntityId,
        crime_kind: String,
        location_id: EntityId,
        game_time_hours: f64,
        #[serde(default)]
        witnesses: Vec<EntityId>,
        #[serde(default)]
        reputation_delta: f32,
    },
    QuestStageChanged {
        quest_id: String,
        stage: u32,
        location_id: EntityId,
        game_time_hours: f64,
        summary: String,
        #[serde(default)]
        witnesses: Vec<EntityId>,
    },
    RadiantBanterTriggered {
        npc_a: EntityId,
        npc_b: EntityId,
        location_id: EntityId,
        game_time_hours: f64,
        #[serde(default)]
        witnesses: Vec<EntityId>,
    },
    SocialGossipTick {
        game_time_hours: f64,
    },
    /// Ephemeral real-time per-NPC sensory snapshot (P-5, journal#98).
    /// Updates `LivePerceptionStore` in RAM — NEVER persisted to KG DAG.
    PerceptionSnapshot {
        game_time_hours: f64,
        location_id: EntityId,
        #[serde(default)]
        is_interior: bool,
        #[serde(default)]
        observations: Vec<NpcLiveAwareness>,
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
    MaterializeAftermath {
        aftermath_id: EntityId,
        location_id: EntityId,
        template: String,
        description: String,
        spawn_specs: Vec<AftermathSpawnSpec>,
    },
    SpawnCourierNote {
        quest_id: EntityId,
        sender: String,
        title: String,
        body: String,
        target_location_id: EntityId,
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
