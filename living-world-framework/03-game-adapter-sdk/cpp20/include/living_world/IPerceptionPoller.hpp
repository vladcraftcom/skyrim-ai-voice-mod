#pragma once
// Live 3D Sensory Perception Poller Interface (P-5 + M63 caller-relative distances + M73 10m hearing).
// Mirrors `plugin/src/PerceptionPoller.cpp` with zero engine-specific dependencies.

#include "Types.hpp"

namespace living_world {

class IPerceptionPoller {
public:
    virtual ~IPerceptionPoller() = default;

    /// Captures live 3D positions (`world_pos_meters`), `is_interior` flag, nearby actors,
    /// nearby ground items (interior-full vs 15m exterior), NPC inventory, and two-layer SocialAuthority.
    virtual PerceptionSnapshotEvent PollSnapshot(double current_game_time_hours) = 0;

    /// Immediately evicts an item from the local perception cache on pickup/transfer (INV-3).
    virtual void NotifyItemRemoved(const EntityId& item_id) = 0;

    /// Synchronizes an NPC's actual live inventory after menu close or transfer (M67/M70).
    virtual std::vector<NpcInventoryItem> InspectNpcInventory(const EntityId& npc_id) = 0;
};

} // namespace living_world
