#pragma once
#include "RE/Skyrim.h"
#include <string>
#include <vector>

enum class WitnessChannel {
    Hearing,
    Sight,
    DetectionOnly
};

class WitnessResolver {
public:
    static constexpr float kUnitsPerMeter = 70.0f;

    static std::string FormatFormId(RE::FormID id);

    /// Maps Skyrim cell / location name into a normalized settlement ID (e.g. "whiterun", "riverwood", "helgen").
    static std::string ResolveLocationId(const RE::TESObjectREFR* ref);

    /// Scans living NPCs in `ProcessLists::highActorHandles` within `radiusMeters * 70.0f` of `origin`.
    /// For `WitnessChannel::DetectionOnly`, requires `actor->RequestDetectionLevel(player) > 0`.
    static std::vector<std::string> ResolveWitnesses(
        const RE::TESObjectREFR* origin,
        float radiusMeters,
        WitnessChannel channel,
        RE::FormID excludeFormId = 0
    );
};
