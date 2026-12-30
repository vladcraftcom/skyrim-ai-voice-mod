#pragma once
// Physical Witness Resolver (INV-1) & Engine World Event Sink.
// Mirrors `plugin/src/WitnessResolver.h` & `plugin/src/WorldEventListener.h`.

#include "Types.hpp"
#include <vector>

namespace living_world {

class IWitnessResolver {
public:
    virtual ~IWitnessResolver() = default;

    /// Enforces INV-1: same interior cell gate + line-of-sight + wall-attenuated hearing (0.35x).
    virtual std::vector<EntityId> ResolveWitnesses(
        const Vec3Meters& origin,
        float sight_radius_m,
        float hearing_radius_m,
        WitnessChannel channel,
        const std::optional<EntityId>& exclude_actor_id = std::nullopt) const = 0;

    virtual EntityId ResolveLocationId(const Vec3Meters& pos) const = 0;
};

class IWorldEventBridge {
public:
    virtual ~IWorldEventBridge() = default;

    /// Subscribe to engine-native combat, death, crime, quest, item, location, and jail events
    /// and forward canonical `GameEvent` envelopes to `IGameBridgeClient`.
    virtual void InstallHooks() = 0;
    virtual void UninstallHooks() = 0;
};

} // namespace living_world
