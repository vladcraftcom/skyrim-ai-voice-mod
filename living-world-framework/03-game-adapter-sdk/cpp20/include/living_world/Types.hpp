#pragma once
// Canonical In-Game Layer Types for Living World AI Framework
// Matches 1:1 with `02-ai-core/crates/domain/src/{protocol,perception,authority,action_graph}.rs`
// and `01-contracts/*.schema.json`. Zero engine-specific dependencies (pure C++20 STL).

#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace living_world {

using EntityId = std::string;
using CommitId = std::string;

struct Envelope {
    std::string id;        // UUID v4
    double ts_game = 0.0;  // In-game clock in hours
    std::string body_json; // Serialized GameEvent or GameCommand
};

enum class InputMode { Speech, Interact };
enum class MovementPace { Walk, Jog, Run, Sprint };
enum class WatchPhase { Idle, Approaching, Acting, HandingOff, Clear };
enum class WitnessChannel { Sight, Hearing, Both };

/// Exact 16 canonical values from `domain::protocol::WatchedActorEventKind`.
enum class WatchedActorEventKind {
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
    LocationChanged,
    PlayerActivated,
    VanillaDialogueStarted,
    ItemChanged,
    PackageIntercepted,
    StateSnapshot,
};

struct Vec3Meters {
    float x = 0.0f;
    float y = 0.0f;
    float z = 0.0f;
};

/// Matches `domain::perception::SeenEntity`.
struct SeenEntity {
    EntityId entity_id;
    std::string label;
    std::string kind;
    float distance_meters = 0.0f;
    Vec3Meters world_pos_meters{};
    std::vector<std::string> state_tags;
};

/// Matches `domain::perception::NearbyGroundItem`.
struct NearbyGroundItem {
    EntityId ref_id;
    std::string name;
    std::string item_kind;
    float distance_meters = 0.0f;
    Vec3Meters world_pos_meters{};
};

/// Matches `domain::perception::HeardSignal`.
struct HeardSignal {
    std::string source_id;
    std::string kind;
    float distance_meters = 0.0f;
    float loudness = 1.0f;
};

/// Matches `domain::protocol::NpcInventoryItem` (emitted via `npc_inventory_updated`).
struct NpcInventoryItem {
    std::string form_id; // Engine item prototype/template ID
    std::string name;
    uint32_t count = 1;
};

/// Matches `domain::authority::ActorAuthorityLink`.
struct ActorAuthorityLink {
    EntityId target_actor_id;
    std::string assoc_kind; // e.g. "BossEmployee", "CommanderSubordinate", "MasterAssistant"
    bool is_superior = false;
};

/// Matches `domain::authority::ActorFactionEntry`.
struct ActorFactionEntry {
    std::string form_id;
    std::string edid;
    int32_t rank = 0;
    bool is_governing = false;
    bool is_vendor = false;
};

/// Matches `domain::authority::NpcAuthoritySnapshot` (emitted via `authority_snapshots_updated`).
struct NpcAuthoritySnapshot {
    EntityId npc_id;
    std::string base_form_id;
    std::vector<ActorFactionEntry> active_factions;
    std::vector<ActorAuthorityLink> authority_links;
};

/// Ephemeral per-NPC sensory snapshot (P-5: RAM-only in AI Core, never persisted to KG DAG).
struct NpcLiveAwareness {
    EntityId npc_id;
    std::string base_form_id;
    std::string voice_type;
    std::string npc_name;
    EntityId location_id;
    bool is_interior = false;
    Vec3Meters world_pos_meters{};
    bool can_see_player = false;
    bool can_hear_player = false;
    int32_t detection_level = 0;
    float distance_to_player_meters = 0.0f;
    std::vector<SeenEntity> seen_entities;
    std::vector<NearbyGroundItem> nearby_items;
    std::vector<HeardSignal> heard_signals;
    std::vector<EntityId> nearby_living_npcs;
    std::vector<EntityId> nearby_dead_npcs;
};

struct PerceptionSnapshotEvent {
    double game_time_hours = 0.0;
    EntityId location_id;
    bool is_interior = false;
    std::vector<NpcLiveAwareness> observations;
};

/// Closed-loop execution acknowledgement (INV-3: Action-Observed World Truth).
struct CommandAckEvent {
    std::string request_id;
    std::string command;
    bool success = false;
    std::string detail;
    std::string data_json = "{}";
};

struct SpatialSpeechCommand {
    std::string request_id;
    EntityId npc_id;
    std::string npc_name;
    std::string text;
    std::string wav_path;
    uint64_t duration_ms = 0;
    bool spatial_3d = true;
    bool is_ambient = false;
    std::optional<EntityId> listener_npc_id;
};

struct ApproachActorCommand {
    std::string request_id;
    EntityId npc_id;
    EntityId target_actor_id;
    float stop_distance_meters = 2.0f;
    MovementPace pace = MovementPace::Walk;
    float walk_speed = 1.0f;
};

struct TransferItemCommand {
    std::string request_id;
    EntityId npc_id;
    EntityId target_actor_id;
    std::string item_name;
    std::string direction; // "give" | "receive"
    std::optional<std::string> artifact_id;
    uint32_t count = 1;
    bool play_handover_anim = true;
};

struct SpawnCustomItemCommand {
    std::string request_id;
    EntityId owner_actor_id;
    std::string artifact_id;
    std::string base_form_id;
    std::string custom_name;
    std::string lore_description;
    bool supports_mark_target = false;
    bool supports_hold_mic = false;
    std::optional<EntityId> linked_actor_id;
};

struct FollowPlayerCommand {
    std::string request_id;
    EntityId actor_id;
    std::string actor_name;
    bool follow = true;
    bool combat_ally = true;
    std::optional<EntityId> destination_location_id;
};

struct AsyncMessageCommand {
    std::string request_id;
    std::string title;
    std::string body;
    std::string sender_name;
    std::optional<std::string> seal_or_badge_asset;
};

} // namespace living_world
