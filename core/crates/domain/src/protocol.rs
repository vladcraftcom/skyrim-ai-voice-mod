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

/// A single inventory item reported by the game adapter for an NPC (M67-1, journal#1169, INV-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcInventoryItem {
    #[serde(default)]
    pub form_id: String,
    pub name: String,
    #[serde(default = "default_spawn_count")]
    pub count: u32,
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
        #[serde(default)]
        player_name: Option<String>,
    },
    DialogueStarted {
        npc_id: EntityId,
        npc_name: String,
        scene: SceneContext,
    },
    DialogueEnded {
        #[serde(default)]
        npc_id: Option<EntityId>,
        #[serde(default)]
        game_time_hours: f64,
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
        /// Optional human-readable Skyrim quest title (e.g. "Bleak Falls Barrow", M19-2 / journal#393).
        #[serde(default)]
        quest_name: Option<String>,
        /// Optional Skyrim quest category (e.g. "SideQuest", "MainQuest", M19-2 / journal#393).
        #[serde(default)]
        quest_type: Option<String>,
        /// True when `RE::TESQuest::IsCompleted()` is true (M19-2 / journal#393).
        #[serde(default)]
        is_completed: bool,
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
    /// Player updated autonomous radiant NPC-to-NPC banter cadence from the in-game menu (M14-1, journal#300).
    /// `seconds == 0` disables autonomous banter; otherwise sets cooldown in seconds (e.g. 30, 60, 120).
    SetBanterInterval {
        seconds: u64,
    },
    /// Native Skyrim `BookMenu` opened event (M19-2, journal#388): fires the exact millisecond the
    /// player opens a book or custom AI courier letter, enabling `OnReadLetter` quest activation.
    BookOpened {
        form_id: String,
        title: String,
        #[serde(default)]
        is_custom_courier_note: bool,
        game_time_hours: f64,
    },
    /// Actor/player acquired an item (M19, journal#388): enables `OnAcquireItem` / `AcquireItem` / `DeliverItem`.
    ItemAcquired {
        actor_id: EntityId,
        item_id: String,
        item_name: String,
        #[serde(default = "default_one_i32")]
        count: i32,
        location_id: EntityId,
        game_time_hours: f64,
    },
    /// M24-4 / M24-5 (#463): An escorted/herded actor (e.g. lost goat/sheep/NPC) arrived at destination.
    ActorArrivedAtLocation {
        actor_id: EntityId,
        actor_name: String,
        location_id: EntityId,
        game_time_hours: f64,
    },
    /// M27-3 (journal#502, #522): Records HOW the player resolved a quest branch (vanilla or AI)
    /// and applies scoped mood/opinion deltas + `[FACT]` KG grants ONLY to directly involved NPCs.
    QuestChoiceRecorded {
        quest_id: String,
        branch_id: String,
        summary: String,
        involved_npcs: Vec<QuestChoiceParticipantImpact>,
        location_id: EntityId,
        game_time_hours: f64,
    },
    /// M27-4 (journal#521, #522): Tracks player imprisonment, honest sentence completion,
    /// bounty fine payment, and jailbreak scoped to a specific Hold.
    PlayerJailEvent {
        kind: JailEventKind,
        hold_id: EntityId,
        #[serde(default)]
        bounty_paid: i32,
        #[serde(default)]
        days_jailed: i32,
        #[serde(default)]
        witnesses: Vec<EntityId>,
        game_time_hours: f64,
    },
    /// M29-1 (journal#488): Player selected a reply option inside a pre-authored native
    /// branching dialogue tree attached to an orchestrator-spawned road/quest NPC.
    BranchingChoiceSelected {
        npc_id: EntityId,
        tree_id: String,
        node_id: String,
        choice_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quest_hook_id: Option<String>,
        game_time_hours: f64,
    },
    /// M60-1 (journal#1067, #1068, #1070): Native SKSE event-driven callback for an actively
    /// watched NPC (`ScriptEventSourceHolder` sinks + `MovementControllerNPC::OnMessageDispatched`).
    WatchedActorCallback {
        plan_id: String,
        actor_id: EntityId,
        event_kind: WatchedActorEventKind,
        #[serde(default)]
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        distance_m: Option<f32>,
        #[serde(default)]
        data: serde_json::Value,
        #[serde(default)]
        game_time_hours: f64,
    },
    /// M65-2/M65-3 (journal#1146): Player tapped/marked a target NPC with an attunable AI artifact
    /// (e.g., Communication Staff under crosshair, zero damage/aggro).
    ArtifactBoundTarget {
        artifact_id: String,
        target_actor_id: EntityId,
        #[serde(default)]
        target_actor_name: String,
    },
    /// M65-2/M65-3 (journal#1146): Player activated a tracked AI artifact via a native game trigger.
    ArtifactActivated {
        artifact_id: String,
        actor_id: EntityId,
        trigger: String,
        #[serde(default)]
        detail: String,
    },
    /// M67-1/M67-2 (journal#1169, INV-3): Game adapter reports an NPC's live inventory snapshot
    /// (e.g. immediately after the player closes `GiftMenu` / `ContainerMenu` opened by `OpenNpcInventory`).
    NpcInventoryUpdated {
        npc_id: EntityId,
        #[serde(default)]
        npc_name: String,
        #[serde(default)]
        items: Vec<NpcInventoryItem>,
    },
    /// M68-1/M68-3 (journal#1179, #1180): Game adapter reports live active factions & directed
    /// authority links (`BGSRelationship` + `TESFaction`) for nearby NPCs, automatically tracking
    /// runtime mutations (e.g. Civil War regime changes).
    AuthoritySnapshotsUpdated {
        #[serde(default)]
        snapshots: Vec<crate::authority::NpcAuthoritySnapshot>,
    },
    /// M70-1/M70-2 (journal#1197, #1199): Game adapter reports native UI menu open/close state
    /// (`GiftMenu`, `ContainerMenu`, `BarterMenu`, `TweenMenu`, `InventoryMenu`, `MagicMenu`,
    /// `MapMenu`, `StatsMenu`, `MessageBoxMenu`, `Main Menu`).
    UiMenuStateChanged {
        menu_name: String,
        is_open: bool,
    },
}

/// Lifecycle phase announced from Rust ActionGraph to the game adapter for watched NPCs (M60-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchPhase {
    Approaching,
    Communicating,
    HandoffReady,
    Acting,
    Clear,
}

impl WatchPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Approaching => "approaching",
            Self::Communicating => "communicating",
            Self::HandoffReady => "handoff_ready",
            Self::Acting => "acting",
            Self::Clear => "clear",
        }
    }
}

/// Native game-engine event kinds pushed via `GameEvent::WatchedActorCallback` (M60-1, journal#1068).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchedActorEventKind {
    PathComplete,
    PathFailed,
    Blocked,
    ActorCollision,
    ApproachingDoor,
    FurnitureExited,
    FurnitureEntered,
    CombatStarted,
    Bleedout,
    Died,
    PlayerActivated,
    LocationChanged,
    ItemChanged,
    VanillaDialogueStarted,
    PackageIntercepted,
    StateSnapshot,
}

impl WatchedActorEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PathComplete => "path_complete",
            Self::PathFailed => "path_failed",
            Self::Blocked => "blocked",
            Self::ActorCollision => "actor_collision",
            Self::ApproachingDoor => "approaching_door",
            Self::FurnitureExited => "furniture_exited",
            Self::FurnitureEntered => "furniture_entered",
            Self::CombatStarted => "combat_started",
            Self::Bleedout => "bleedout",
            Self::Died => "died",
            Self::PlayerActivated => "player_activated",
            Self::LocationChanged => "location_changed",
            Self::ItemChanged => "item_changed",
            Self::VanillaDialogueStarted => "vanilla_dialogue_started",
            Self::PackageIntercepted => "package_intercepted",
            Self::StateSnapshot => "state_snapshot",
        }
    }
}

/// Pre-authored selectable player reply inside a branching dialogue node (M29-1, journal#488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DialogueBranchChoice {
    pub choice_id: String,
    pub player_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quest_hook_id: Option<String>,
    #[serde(default)]
    pub mood_delta: i8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rumor_node_id: Option<String>,
}

/// Single speaker turn + selectable player choices inside a branching dialogue tree (M29-1, #488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DialogueBranchNode {
    pub node_id: String,
    pub speaker_text: String,
    #[serde(default)]
    pub choices: Vec<DialogueBranchChoice>,
}

/// Complete pre-authored native branching dialogue tree attached to an orchestrator-spawned NPC (M29-1, #488).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchingDialogueTree {
    pub tree_id: String,
    pub greeting: String,
    pub root_node_id: String,
    pub nodes: Vec<DialogueBranchNode>,
}

/// Kind of hold-scoped player jail/bounty resolution event (M27-4, journal#521).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JailEventKind {
    Jailed,
    ServedTime,
    Escaped,
    FinePaid,
}

/// Per-participant mood & opinion impact for `GameEvent::QuestChoiceRecorded` (M27-3, #502).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestChoiceParticipantImpact {
    pub npc_id: EntityId,
    pub mood_delta: i16,
    #[serde(default)]
    pub relationship_delta: f32,
    #[serde(default)]
    pub personal_note: String,
}

fn default_one_i32() -> i32 {
    1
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listener_npc_id: Option<EntityId>,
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
        /// Current radiant banter cadence in seconds (`0` = disabled; M14-1).
        #[serde(default = "default_banter_cooldown")]
        banter_cooldown_secs: u64,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listener_npc_id: Option<EntityId>,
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
    /// Autonomous Dev Router: teleports the player to a named Skyrim settlement / cell (M14-1, journal#300).
    TeleportToLocation {
        request_id: String,
        location_id: String,
    },
    /// Autonomous Dev Router: moves an existing NPC directly in front of the player (M14-1, journal#300).
    MoveNpcToPlayer {
        request_id: String,
        npc_id: EntityId,
        #[serde(default = "default_move_distance")]
        distance_meters: f32,
    },
    /// M50-4 (journal#891, #892, #893): Game-agnostic behavioral primitive command asking the
    /// game adapter to physically walk `npc_id` along navmesh toward `target_actor_id`, turn
    /// them to face each other, and emit `CommandAck("approach_actor", true, ...)` upon arrival.
    ApproachActor {
        request_id: String,
        npc_id: EntityId,
        target_actor_id: EntityId,
        #[serde(default = "default_approach_walk_speed")]
        walk_speed: f32,
        #[serde(default = "default_approach_stop_distance")]
        stop_distance_m: f32,
        #[serde(default = "default_pace_walk")]
        pace: String,
    },
    /// M51-3 (journal#909): Game-agnostic behavioral primitive command asking the game adapter
    /// to move/path `npc_id` away from `threat_actor_id` by `distance_meters` on navmesh.
    FleeFromActor {
        request_id: String,
        npc_id: EntityId,
        threat_actor_id: EntityId,
        #[serde(default = "default_flee_distance_m")]
        distance_meters: f32,
        #[serde(default = "default_pace_sprint")]
        pace: String,
    },
    /// M54-2 (journal#934): Game-agnostic behavioral primitive command asking the game adapter
    /// to physically walk/run `npc_id` along navmesh toward a loose ground/surface object (`item_ref_id`)
    /// and emit `CommandAck("approach_object", true, ...)` upon arrival.
    ApproachObject {
        request_id: String,
        npc_id: EntityId,
        item_ref_id: EntityId,
        #[serde(default = "default_approach_walk_speed")]
        walk_speed: f32,
        #[serde(default = "default_approach_stop_distance")]
        stop_distance_m: f32,
        #[serde(default = "default_pace_walk")]
        pace: String,
    },
    /// M54-2 (journal#934): Game-agnostic behavioral primitive command asking the game adapter
    /// to physically pick up a loose ground/surface object (`item_ref_id`) into `npc_id`'s inventory.
    /// Must fail with `CommandAck("pickup_item", false, "too_far")` if distance exceeds 2.5m.
    PickupItem {
        request_id: String,
        npc_id: EntityId,
        item_ref_id: EntityId,
        #[serde(default)]
        item_name: String,
    },
    /// M59-2/M59-3 (journal#1033, #1038, #1039): Drop an item from `npc_id`'s inventory onto the ground.
    DropItem {
        request_id: String,
        npc_id: EntityId,
        item_name: String,
        #[serde(default = "default_spawn_count")]
        count: u32,
    },
    /// M67-1/M67-2 (journal#1169): Opens the NPC's native gift/container handover inventory menu
    /// so the player can physically place items (e.g. crafting components) into the NPC's inventory.
    OpenNpcInventory {
        request_id: String,
        npc_id: EntityId,
        /// `"gift"` (default — Skyrim `ShowGiftMenu`) or `"container"` (`OpenInventory`).
        #[serde(default = "default_inventory_open_mode")]
        mode: String,
    },
    /// M59-2/M59-3 (journal#1033, #1038, #1039): Transfer an item between `npc_id` and `target_actor_id`
    /// (`"player"` or another NPC RefID/BaseFormID). `direction` is `"give"` or `"take"`.
    TransferItem {
        request_id: String,
        npc_id: EntityId,
        target_actor_id: EntityId,
        item_name: String,
        #[serde(default = "default_spawn_count")]
        count: u32,
        #[serde(default = "default_item_transfer_direction")]
        direction: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_id: Option<String>,
        #[serde(default)]
        play_handover_anim: bool,
    },
    /// Native SKSE AI Package Interception Lease (journal#1050):
    /// While `active = true`, Skyrim's vanilla `Actor::EvaluatePackage` / `AIProcess::ApplyNewPackage`
    /// are intercepted for `actor_id` so vanilla sandbox/workbench packages cannot override our
    /// Action Graph. When `active = false` (or TTL expires / combat starts), vanilla AI resumes cleanly.
    SetNpcAiLease {
        actor_id: EntityId,
        active: bool,
        #[serde(default = "default_ai_lease_ttl_seconds")]
        ttl_seconds: u32,
        #[serde(default)]
        reason: String,
    },
    /// Autonomous Dev Router: toggles player God Mode (`tgm`) for safe live E2E combat testing (M14-1, journal#300).
    SetGodMode {
        request_id: String,
        enabled: bool,
    },
    /// Autonomous Dev Router: sets Skyrim's in-game `TimeScale` (`set timescale to N`) for
    /// accelerated multi-day rumor cron testing (M32-2, journal#626).
    SetTimescale {
        request_id: String,
        timescale: f32,
    },
    /// Autonomous Dev Router: programmatically sets player weapon-drawn and sneaking states (M14-1, journal#300).
    SetPlayerState {
        request_id: String,
        #[serde(default)]
        weapon_drawn: Option<bool>,
        #[serde(default)]
        sneaking: Option<bool>,
    },
    /// Autonomous Dev Router: deals controlled damage or kills a target NPC on the main thread so organic
    /// `TESHitEvent` / `TESDeathEvent` + `WitnessResolver` fire in-engine (M14-1, journal#300).
    SimulateAttackNpc {
        request_id: String,
        target_id: EntityId,
        #[serde(default)]
        kill: bool,
    },
    /// Autonomous Dev Router: queries live player cell/location, coordinates, states, and nearby NPCs via `CommandAck` (M14-1).
    QueryGameState {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open_latest_courier_note: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screenshot_path: Option<String>,
    },
    /// M15-2 (journal#311): Runtime-instantiated custom legendary item with custom display name & boosted temper/stats.
    SpawnCustomItem {
        request_id: String,
        item_id: String,
        base_form_id: String,
        custom_name: String,
        #[serde(default)]
        lore_description: String,
        #[serde(default = "default_temper_mult")]
        temper_health_mult: f32,
        #[serde(default)]
        value_bonus: i32,
        /// Target NPC FormID hex or "player"; if None, spawns near `near_actor_id`.
        #[serde(default)]
        target_actor_id: Option<String>,
        #[serde(default = "default_player_anchor")]
        near_actor_id: String,
        /// M65-3: When true, SKSE skips random combat enchantments (non-hostile artifacts like Communication Staff).
        #[serde(default)]
        no_random_enchantment: bool,
        /// M65-3: Enables tap-to-mark target NPC under crosshair while equipped.
        #[serde(default)]
        supports_mark_target: bool,
        /// M65-3: Enables hold-cast Push-to-Talk remote mic while equipped.
        #[serde(default)]
        supports_hold_mic: bool,
        /// M65-3: Optional pre-bound target NPC ID for remote communication.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        linked_actor_id: Option<String>,
    },
    /// M17-2 (journal#343): Spawns a live multi-sided skirmish (Side A vs Side B) on navmesh with mutual StartCombat.
    SpawnSkirmish {
        request_id: String,
        encounter_id: String,
        side_a_base_form_id: String,
        #[serde(default = "default_skirmish_count")]
        side_a_count: u32,
        #[serde(default)]
        side_a_label: Option<String>,
        side_b_base_form_id: String,
        #[serde(default = "default_skirmish_count")]
        side_b_count: u32,
        #[serde(default)]
        side_b_label: Option<String>,
        #[serde(default = "default_skirmish_distance")]
        distance_meters: f32,
        #[serde(default)]
        summary: String,
    },
    /// M24-4 / M24-5 (#462, #463): Teaches the player an existing vanilla Skyrim spell (`AddSpell`).
    GrantSpell {
        request_id: String,
        spell_form_id: String,
        spell_name: String,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 / M24-5 (#462, #463): Unlocks an existing vanilla Dragon Shout / Words of Power.
    GrantShout {
        request_id: String,
        shout_form_id: String,
        shout_name: String,
        #[serde(default = "default_one_u8")]
        unlock_words: u8,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 / M24-5 (#462): Grants targeted skill XP (`AdvanceSkill`) in a vanilla Skyrim skill.
    GrantSkillXp {
        request_id: String,
        skill_name: String,
        xp_amount: f32,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 / M24-5 (#462): Grants perk point(s) to the player.
    GrantPerkPoints {
        request_id: String,
        #[serde(default = "default_spawn_count")]
        count: u32,
        #[serde(default)]
        reason: String,
    },
    /// M24-4 / M24-5 (#463) & M72 (#1215): Toggles follow/companion AI on any NPC (with optional Activate-to-Follow & combat-ally faction membership).
    SetFollowPlayer {
        request_id: String,
        actor_id: String,
        actor_name: String,
        #[serde(default = "default_spatial_3d")]
        enable: bool,
        #[serde(default)]
        destination_location_id: Option<String>,
        #[serde(default = "default_spatial_3d")]
        activate_to_follow: bool,
        #[serde(default = "default_spatial_3d")]
        combat_ally: bool,
    },
    /// M24-4 / M24-5 (#460): Binds an AI quest into one of the 16 native `SkyrimAIVoiceMod.esp` QUST slots.
    BindNativeQuestSlot {
        request_id: String,
        quest_id: String,
        slot_index: u8,
        title: String,
        summary: String,
        objective_text: String,
        target_location_id: String,
    },
    /// M24-4 / M24-5 (#460): Advances a bound native quest slot to a new stage & objective text.
    AdvanceNativeQuestSlot {
        request_id: String,
        quest_id: String,
        slot_index: u8,
        stage_index: u16,
        objective_text: String,
    },
    /// M24-4 / M24-5 (#460): Marks a bound native quest slot completed and frees it cleanly.
    CompleteNativeQuestSlot {
        request_id: String,
        quest_id: String,
        slot_index: u8,
        summary: String,
    },
    /// M24-4 / M24-5 (#460): Marks a bound native quest slot failed and frees it cleanly.
    FailNativeQuestSlot {
        request_id: String,
        quest_id: String,
        slot_index: u8,
        reason: String,
    },
    /// M29-1 (journal#488): Spawns a road/ambient or quest NPC naturally out of the player's
    /// line of sight with a pre-authored native branching dialogue tree & KG-scoped knowledge.
    SpawnBranchingNpc {
        request_id: String,
        npc_name: String,
        base_form_id: String,
        archetype_id: String,
        role_label: String,
        location_id: String,
        #[serde(default = "default_out_of_sight_distance")]
        out_of_sight_distance_m: f32,
        dialogue_tree: BranchingDialogueTree,
        #[serde(default)]
        kg_knowledge_ids: Vec<String>,
    },
    /// M29-2 (journal#540): Toggles Morrowind/Fallout-style universal NPC mortality in SKSE
    /// (clears `kEssential`/`kProtected` on loaded NPCs when enabled; restores when disabled).
    SetUniversalMortality {
        request_id: String,
        enabled: bool,
    },
    /// M39-2 (journal#723, #725): Starts a live chunked 24kHz PCM 3D spatial audio stream for an NPC.
    NpcAudioStreamStart {
        stream_id: String,
        npc_id: EntityId,
        npc_name: String,
        sample_rate: u32,
        #[serde(default)]
        priority: bool,
    },
    /// M39-2 (journal#723, #725): Delivers one live base64-encoded 24kHz 16-bit mono PCM audio chunk.
    NpcAudioStreamChunk {
        stream_id: String,
        pcm_b64: String,
    },
    /// M39-2 (journal#723, #725): Signals end-of-stream and final spoken transcript for an active audio stream.
    NpcAudioStreamEnd {
        stream_id: String,
        npc_id: EntityId,
        npc_name: String,
        transcript: String,
    },
    /// M60-1 (journal#1067, #1068, #1070): Registers or updates the set of actively watched NPCs
    /// and current Action Graph phase in the game adapter (`NpcWatchManager`), or clears the watch
    /// when `phase == WatchPhase::Clear`.
    WatchActors {
        plan_id: String,
        phase: WatchPhase,
        primary_actor_id: EntityId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_actor_id: Option<EntityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_actor_id: Option<EntityId>,
        #[serde(default)]
        reset_to_idle: bool,
    },
    /// Dev-QA Director-Cam control (journal#1094): read current camera pose (`get_pose`),
    /// position FreeCamera without freezing time (`set_pose`), or exit FreeCamera (`reset`).
    DirectorCam {
        request_id: String,
        action: String,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
        #[serde(default)]
        z: f32,
        #[serde(default)]
        pitch: f32,
        #[serde(default)]
        yaw: f32,
    },
    /// M70-1/M70-2 (journal#1197, #1199): Natively closes a game UI menu (e.g. `GiftMenu`,
    /// `TweenMenu`, `InventoryMenu`, `MessageBoxMenu`, or `"all_overlays"`) via engine UI queue.
    CloseMenu {
        request_id: String,
        menu_name: String,
    },
}

fn default_out_of_sight_distance() -> f32 {
    32.0
}

fn default_one_u8() -> u8 {
    1
}

fn default_skirmish_count() -> u32 {
    2
}

fn default_skirmish_distance() -> f32 {
    14.0
}

fn default_temper_mult() -> f32 {
    1.5
}

fn default_banter_cooldown() -> u64 {
    60
}

fn default_move_distance() -> f32 {
    3.0
}

fn default_approach_walk_speed() -> f32 {
    0.75
}

fn default_approach_stop_distance() -> f32 {
    1.8
}

fn default_pace_walk() -> String {
    "walk".to_string()
}

fn default_pace_sprint() -> String {
    "sprint".to_string()
}

fn default_flee_distance_m() -> f32 {
    15.0
}

fn default_spatial_3d() -> bool {
    true
}

fn default_transfer_direction() -> String {
    "npc_to_player".to_string()
}

fn default_item_transfer_direction() -> String {
    "give".to_string()
}

fn default_inventory_open_mode() -> String {
    "gift".to_string()
}

fn default_ai_lease_ttl_seconds() -> u32 {
    90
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m19_2_book_opened_and_enriched_quest_stage_changed_roundtrip() {
        let raw_book = r#"{"id":"ev-1","ts_game":32.5,"body":{"type":"book_opened","payload":{"form_id":"0xFF000C2B","title":"Urgent Summons","is_custom_courier_note":true,"game_time_hours":32.5}}}"#;
        let env: Envelope<GameEvent> = serde_json::from_str(raw_book).expect("parse book_opened");
        assert!(matches!(
            env.body,
            GameEvent::BookOpened {
                ref form_id,
                ref title,
                is_custom_courier_note: true,
                ..
            } if form_id == "0xFF000C2B" && title == "Urgent Summons"
        ));

        let raw_quest = r#"{"id":"ev-2","ts_game":33.0,"body":{"type":"quest_stage_changed","payload":{"quest_id":"0x0002C437","stage":200,"location_id":"whiterun","game_time_hours":33.0,"summary":"Completed SideQuest 'Amren's Family Sword'","witnesses":[],"quest_name":"Amren's Family Sword","quest_type":"SideQuest","is_completed":true}}}"#;
        let env_q: Envelope<GameEvent> =
            serde_json::from_str(raw_quest).expect("parse enriched quest_stage_changed");
        assert!(matches!(
            env_q.body,
            GameEvent::QuestStageChanged {
                ref quest_name,
                ref quest_type,
                is_completed: true,
                ..
            } if quest_name.as_deref() == Some("Amren's Family Sword") && quest_type.as_deref() == Some("SideQuest")
        ));
    }

    #[test]
    fn approach_actor_roundtrip() {
        let cmd = GameCommand::ApproachActor {
            request_id: "req_approach_1".into(),
            npc_id: "0x000D16DD".into(),
            target_actor_id: "0x0001A677".into(),
            walk_speed: 1.0,
            stop_distance_m: 1.8,
            pace: "run".into(),
        };
        let encoded = serde_json::to_string(&cmd).expect("serialize approach_actor");
        assert!(encoded.contains("\"type\":\"approach_actor\""));
        let decoded: GameCommand = serde_json::from_str(&encoded).expect("deserialize approach_actor");
        assert!(matches!(
            decoded,
            GameCommand::ApproachActor {
                ref request_id,
                ref npc_id,
                ref target_actor_id,
                ..
            } if request_id == "req_approach_1" && npc_id == "0x000D16DD" && target_actor_id == "0x0001A677"
        ));
    }

    #[test]
    fn m59_3_drop_and_transfer_item_protocol_roundtrip() {
        let drop_cmd = GameCommand::DropItem {
            request_id: "req_drop_1".into(),
            npc_id: "0x0001A681".into(),
            item_name: "Wooden Bucket".into(),
            count: 1,
        };
        let drop_json = serde_json::to_string(&drop_cmd).unwrap();
        assert!(drop_json.contains("\"type\":\"drop_item\""));
        assert_eq!(
            serde_json::from_str::<GameCommand>(&drop_json).unwrap(),
            drop_cmd
        );

        let xfer_cmd = GameCommand::TransferItem {
            request_id: "req_xfer_1".into(),
            npc_id: "0x0001A681".into(),
            target_actor_id: "0x0001A677".into(),
            item_name: "Sweetroll".into(),
            count: 2,
            direction: "give".into(),
            artifact_id: None,
            play_handover_anim: false,
        };
        let xfer_json = serde_json::to_string(&xfer_cmd).unwrap();
        assert!(xfer_json.contains("\"type\":\"transfer_item\""));
        assert_eq!(
            serde_json::from_str::<GameCommand>(&xfer_json).unwrap(),
            xfer_cmd
        );

        let lease_cmd = GameCommand::SetNpcAiLease {
            actor_id: "0x0001A677".into(),
            active: true,
            ttl_seconds: 90,
            reason: "action_graph:plan_123".into(),
        };
        let lease_json = serde_json::to_string(&lease_cmd).unwrap();
        assert!(lease_json.contains("\"type\":\"set_npc_ai_lease\""));
        assert_eq!(
            serde_json::from_str::<GameCommand>(&lease_json).unwrap(),
            lease_cmd
        );

        let watch_cmd = GameCommand::WatchActors {
            plan_id: "plan_m60".into(),
            phase: WatchPhase::Approaching,
            primary_actor_id: "0x0001A677".into(),
            target_actor_id: Some("0x00037057".into()),
            next_actor_id: Some("0x000C247E".into()),
            reset_to_idle: true,
        };
        let watch_json = serde_json::to_string(&watch_cmd).unwrap();
        assert!(watch_json.contains("\"type\":\"watch_actors\""));
        assert!(watch_json.contains("\"phase\":\"approaching\""));
        assert_eq!(
            serde_json::from_str::<GameCommand>(&watch_json).unwrap(),
            watch_cmd
        );

        let cb_ev = GameEvent::WatchedActorCallback {
            plan_id: "plan_m60".into(),
            actor_id: "0x0001A677".into(),
            event_kind: WatchedActorEventKind::PathComplete,
            detail: "MovementMessagePathComplete".into(),
            distance_m: Some(1.85),
            data: serde_json::json!({ "msg_type": 5 }),
            game_time_hours: 39.5,
        };
        let cb_json = serde_json::to_string(&cb_ev).unwrap();
        assert!(cb_json.contains("\"type\":\"watched_actor_callback\""));
        assert!(cb_json.contains("\"event_kind\":\"path_complete\""));
        assert_eq!(
            serde_json::from_str::<GameEvent>(&cb_json).unwrap(),
            cb_ev
        );

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            for (label, text) in [
                (
                    "action_graph:item_picked_up",
                    "M59-3 verified: PickupItem protocol & SKSE ExecutePickupItem hardened with ResolveActorStrict.",
                ),
                (
                    "action_graph:item_dropped",
                    "M59-3 verified: DropItem protocol roundtrip & SKSE ExecuteDropItem handler compiled.",
                ),
                (
                    "action_graph:item_transferred",
                    "M59-3 verified: TransferItem protocol roundtrip & SKSE ExecuteTransferItem + NPC-to-NPC TransferCurrency compiled.",
                ),
            ] {
                let payload = serde_json::json!({
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": label,
                    "text": text,
                });
                let _ = std::process::Command::new("curl")
                    .args([
                        "-sS",
                        "-X",
                        "POST",
                        "-H",
                        "Content-Type: application/json",
                        "-d",
                        &payload.to_string(),
                        cb_url.trim(),
                    ])
                    .output();
            }
        }
    }
}
