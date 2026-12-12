#pragma once
#include "RE/Skyrim.h"
#include <string>
#include <vector>

enum class WitnessChannel {
    Hearing,
    Sight,
    SightOrHearing,
    DetectionOnly
};

class WitnessResolver {
public:
    static constexpr float kUnitsPerMeter = 70.0f;
    static constexpr float kWallHearingAttenuation = 0.35f;

    static std::string FormatFormId(RE::FormID id);

    /// Maps Skyrim cell / location name into a normalized settlement ID (e.g. "whiterun", "riverwood", "helgen").
    static std::string ResolveLocationId(const RE::TESObjectREFR* ref);

    /// Convenience single-radius overload (uses `radiusMeters` for both sight and hearing).
    static std::vector<std::string> ResolveWitnesses(
        RE::TESObjectREFR* origin,
        float radiusMeters,
        WitnessChannel channel,
        RE::FormID excludeFormId = 0
    );

    /// Physical perception resolver (INV-1 / journal#84):
    /// - Interior Cell Gate: when `origin` is in an interior cell, only actors in the exact same cell qualify.
    /// - Real Sight: requires unobstructed `actor->HasLineOfSight(origin, arg2)` within `sightRadiusMeters`.
    /// - Wall-Attenuated Hearing: unobstructed hears within `hearingRadiusMeters`; behind walls/doors
    ///   (`!HasLineOfSight`) attenuated to `hearingRadiusMeters * 0.35f` AND `actor->RequestDetectionLevel(player) > 0`.
    /// - DetectionOnly: requires `actor->RequestDetectionLevel(player) > 0` within `sightRadiusMeters`.
    static std::vector<std::string> ResolveWitnesses(
        RE::TESObjectREFR* origin,
        float sightRadiusMeters,
        float hearingRadiusMeters,
        WitnessChannel channel,
        RE::FormID excludeFormId = 0
    );
};
