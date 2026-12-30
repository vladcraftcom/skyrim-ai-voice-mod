#pragma once
// Closed-Loop Physical Action Executor Interface (INV-3 + M51/M59-M72).
// Mirrors `plugin/src/GameCommandExecutor.h` with zero engine-specific dependencies.

#include "Types.hpp"

namespace living_world {

class IActionExecutor {
public:
    virtual ~IActionExecutor() = default;

    /// M70 Reachability Gate: must reject if not in same interior cell and > 30m exterior (`target_unreachable`).
    virtual CommandAckEvent ExecuteApproachActor(const ApproachActorCommand& cmd) = 0;
    virtual CommandAckEvent ExecutePickupItem(const std::string& request_id, const EntityId& actor_id, const EntityId& item_id) = 0;

    /// M70 Proximity Gate: must verify <= 5m between actors before transferring (`target_unreachable`).
    virtual CommandAckEvent ExecuteTransferItem(const TransferItemCommand& cmd) = 0;

    /// M67/M69: Opens native gift/trade/container UI for `npc_id`; closing menu must emit `npc_inventory_updated`.
    virtual CommandAckEvent ExecuteOpenNpcInventory(const std::string& request_id, const EntityId& npc_id) = 0;
    virtual CommandAckEvent ExecuteCloseMenu(const std::string& request_id, const std::string& menu_name) = 0;

    /// M65/M69: Spawns custom-named artifact directly into `owner_actor_id` inventory.
    virtual CommandAckEvent ExecuteCraftCustomItem(const SpawnCustomItemCommand& cmd) = 0;

    /// M72: Universal Any-NPC Companion recruit/dismiss with optional `combat_ally` team/faction membership.
    virtual CommandAckEvent ExecuteSetFollowPlayer(const FollowPlayerCommand& cmd) = 0;
};

} // namespace living_world
