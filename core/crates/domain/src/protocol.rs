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
    /// Outbound command execution acknowledgement from the game adapter (DEV-1 / journal#113).
    CommandAck {
        request_id: String,
        command: String,
        success: bool,
        detail: String,
        #[serde(default)]
        data: serde_json::Value,
    },
    /// Player response to a native Skyrim modal consent dialog (DEV-5 / journal#118).
    PlayerConsentResult {
        request_id: String,
        npc_id: EntityId,
        accepted: bool,
        item_form_id: String,
        amount: i32,
    },
    /// Player requested a live OpenAI model switch from the in-game Cost Control Menu (journal#153).
    SetLlmModel {
        model: String,
    },
    /// Player requested to open the native in-game AI Cost Control & Model Selector menu (journal#153).
    RequestAiCostMenu,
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
        #[serde(default)]
        request_id: Option<String>,
        quest_id: EntityId,
        sender: String,
        title: String,
        body: String,
        target_location_id: EntityId,
    },
    ConsoleNotice {
        text: String,
    },
    /// Programmatically loads a Skyrim `.ess` save via `BGSSaveLoadManager::Load` (DEV-1/2).
    LoadSave {
        request_id: String,
        save_name: String,
    },
    /// Shows an in-game HUD notification banner (`RE::SendHUDMessage::ShowHUDMessage`).
    ShowNotification {
        text: String,
    },
    /// Spawns one or more actors in-world near an anchor actor (DEV-3 / journal#116).
    SpawnActor {
        request_id: String,
        /// Hex FormID string (e.g. "0x00023AB8" or "0x00039D5E").
        base_form_id: String,
        /// Anchor actor FormID hex or "player" (default "player").
        #[serde(default = "default_player_anchor")]
        near_actor_id: String,
        #[serde(default = "default_spawn_distance")]
        distance_meters: f32,
        #[serde(default = "default_spawn_count")]
        count: u32,
        #[serde(default)]
        hostile: bool,
        #[serde(default)]
        custom_name: Option<String>,
    },
    /// Spawns an item either into a target actor's inventory or into the world near an anchor (DEV-3).
    SpawnItem {
        request_id: String,
        base_form_id: String,
        /// If Some("player") or Some("0x..."), adds directly to that actor's inventory; else spawns in world.
        #[serde(default)]
        target_actor_id: Option<String>,
        #[serde(default = "default_player_anchor")]
        near_actor_id: String,
        #[serde(default = "default_spawn_count")]
        count: u32,
    },
    /// Transfers gold between an NPC and the player (DEV-5 / journal#118).
    TransferCurrency {
        request_id: String,
        npc_id: EntityId,
        #[serde(default)]
        npc_name: String,
        amount: i32,
        /// "npc_to_player" (default) or "player_to_npc".
        #[serde(default = "default_transfer_direction")]
        direction: String,
    },
    /// Opens a native Skyrim modal `MessageBoxMenu` asking the player for consent to transfer gold/items to an NPC (DEV-5).
    RequestPlayerConsent {
        request_id: String,
        npc_id: EntityId,
        #[serde(default)]
        npc_name: String,
        prompt: String,
        /// Hex FormID (default "0x0000000F" Gold001).
        #[serde(default = "default_gold_form_id")]
        item_form_id: String,
        amount: i32,
    },
    /// Physically turns an NPC toward a target actor or relative yaw offset (`TESObjectREFR::SetAngle`, M4A-2 / journal#109).
    LookAt {
        request_id: String,
        npc_id: EntityId,
        /// Target actor FormID hex or "player" (optional if angle_offset_deg is used).
        #[serde(default)]
        target_actor_id: Option<String>,
        /// Relative yaw offset in degrees (used when target_actor_id is None).
        #[serde(default)]
        angle_offset_deg: f32,
    },
    /// Opens a native Skyrim `MessageBoxMenu` showing live AI token/USD spending and clickable OpenAI model buttons (journal#153).
    ShowAiCostMenu {
        request_id: String,
        active_model: String,
        available_models: Vec<String>,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        estimated_usd: f64,
        calls_count: u64,
    },
    /// Unaddressed ambient self-talk / spoken thought into the world (not directed at player or a specific listener, journal#187).
    NpcSpeakAmbient {
        request_id: String,
        npc_id: EntityId,
        npc_name: String,
        text: String,
        audio_path: Option<String>,
        duration_ms: u64,
        voice_profile: Option<VoiceProfile>,
        #[serde(default = "default_spatial_3d")]
        spatial_3d: bool,
    },
    /// Live AI-layer observability entry streamed to an in-game debug HUD overlay (M12, journal#246).
    DebugOverlayEvent {
        /// Category tag: `"saw"`, `"heard"`, `"trigger"`, `"worldview"`, `"ambient"`, `"banter"`, `"rumor"`, `"life"`.
        category: String,
        /// Actor or subsystem label (e.g., `"Amren"`, `"Whiterun Guard"`, `"WorldSim"`).
        npc_name: String,
        /// Concise one-line headline shown in the overlay feed.
        summary: String,
        /// Optional deeper explanation (e.g., cause -> conclusion, certainty %, distance).
        #[serde(default)]
        detail: String,
        #[serde(default)]
        game_time_hours: f64,
    },
}

fn default_spatial_3d() -> bool {
    true
}

fn default_transfer_direction() -> String {
    "npc_to_player".to_string()
}

fn default_gold_form_id() -> String {
    "0x0000000F".to_string()
}

fn default_player_anchor() -> String {
    "player".to_string()
}

fn default_spawn_distance() -> f32 {
    5.0
}

fn default_spawn_count() -> u32 {
    1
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
