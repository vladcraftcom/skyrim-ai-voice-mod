#pragma once
// Bidirectional Engine NPC Watch Manager (M60) & Vanilla AI Lease Controller.
// Mirrors `plugin/src/NpcWatchManager.*` and `plugin/src/VanillaAiInterceptor.*`.

#include "Types.hpp"
#include <functional>
#include <vector>

namespace living_world {

class INpcWatchManager {
public:
    using WatchCallback = std::function<void(const EntityId& actor_id, WatchedActorEventKind kind, const std::string& detail)>;

    virtual ~INpcWatchManager() = default;

    /// Registers engine-native path/combat/interaction/inventory callbacks for the active Action Graph plan.
    virtual void WatchActors(const std::string& plan_id, WatchPhase phase, const std::vector<EntityId>& actor_ids) = 0;
    virtual void ClearWatch(const std::string& plan_id) = 0;
    virtual void SetCallback(WatchCallback cb) = 0;
};

class IAiLeaseController {
public:
    virtual ~IAiLeaseController() = default;

    /// Acquires exclusive AI lease (pauses vanilla BehaviorTree/AI Package/SmartTerrain) while Action Graph owns `actor_id`.
    virtual bool AcquireLease(const EntityId& actor_id, const std::string& plan_id) = 0;

    /// Releases lease and cleanly restores the actor's native game schedule/sandbox.
    virtual bool ReleaseLease(const EntityId& actor_id, const std::string& plan_id) = 0;
};

} // namespace living_world
