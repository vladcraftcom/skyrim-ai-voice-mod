#include "WitnessResolver.h"
#include "RE/P/ProcessLists.h"
#include <algorithm>
#include <cctype>
#include <iomanip>
#include <sstream>

std::string WitnessResolver::FormatFormId(RE::FormID id) {
    std::ostringstream oss;
    oss << "0x" << std::hex << std::uppercase << std::setfill('0') << std::setw(8) << id;
    return oss.str();
}

std::string WitnessResolver::ResolveLocationId(const RE::TESObjectREFR* ref) {
    std::string raw;
    if (ref) {
        if (auto* loc = ref->GetCurrentLocation(); loc && loc->GetName() && loc->GetName()[0] != '\0') {
            raw = loc->GetName();
        } else if (auto* cell = ref->GetParentCell(); cell && cell->GetName() && cell->GetName()[0] != '\0') {
            raw = cell->GetName();
        }
    }
    std::string lower = raw;
    std::transform(lower.begin(), lower.end(), lower.begin(),
        [](unsigned char c) { return static_cast<char>(std::tolower(c)); });

    if (lower.find("whiterun") != std::string::npos || lower.find("dragonsreach") != std::string::npos) return "whiterun";
    if (lower.find("riverwood") != std::string::npos) return "riverwood";
    if (lower.find("helgen") != std::string::npos) return "helgen";
    if (lower.find("rorikstead") != std::string::npos) return "rorikstead";
    if (lower.find("falkreath") != std::string::npos) return "falkreath";
    if (lower.find("riften") != std::string::npos) return "riften";
    if (lower.find("windhelm") != std::string::npos) return "windhelm";
    if (lower.find("solitude") != std::string::npos) return "solitude";
    return raw.empty() ? "whiterun" : raw;
}

std::vector<std::string> WitnessResolver::ResolveWitnesses(
    RE::TESObjectREFR* origin,
    float radiusMeters,
    WitnessChannel channel,
    RE::FormID excludeFormId
) {
    return ResolveWitnesses(origin, radiusMeters, radiusMeters, channel, excludeFormId);
}

std::vector<std::string> WitnessResolver::ResolveWitnesses(
    RE::TESObjectREFR* origin,
    float sightRadiusMeters,
    float hearingRadiusMeters,
    WitnessChannel channel,
    RE::FormID excludeFormId
) {
    std::vector<std::string> witnesses;
    if (!origin) {
        return witnesses;
    }

    const float maxRadiusMeters = (std::max)(sightRadiusMeters, hearingRadiusMeters);
    if (maxRadiusMeters <= 0.0f) {
        return witnesses;
    }

    auto* player = RE::PlayerCharacter::GetSingleton();
    auto* processLists = RE::ProcessLists::GetSingleton();
    if (!processLists) {
        return witnesses;
    }

    auto* originCell = origin->GetParentCell();
    const bool originIsInterior = originCell && originCell->IsInteriorCell();
    const auto originPos = origin->GetPosition();

    const float maxDist = maxRadiusMeters * kUnitsPerMeter;
    const float maxDistSq = maxDist * maxDist;

    const float sightDist = sightRadiusMeters * kUnitsPerMeter;
    const float sightDistSq = sightDist * sightDist;

    const float hearClearDist = hearingRadiusMeters * kUnitsPerMeter;
    const float hearClearDistSq = hearClearDist * hearClearDist;

    const float hearWallDist = hearingRadiusMeters * kWallHearingAttenuation * kUnitsPerMeter;
    const float hearWallDistSq = hearWallDist * hearWallDist;

    for (auto& handle : processLists->highActorHandles) {
        auto actorPtr = handle.get();
        auto* actor = actorPtr.get();
        if (!actor || actor == player || actor->IsDead()) {
            continue;
        }
        if (excludeFormId != 0 && actor->GetFormID() == excludeFormId) {
            continue;
        }

        // Interior Cell Gate: interior events never leak to actors in another cell.
        if (originIsInterior && actor->GetParentCell() != originCell) {
            continue;
        }

        const auto pos = actor->GetPosition();
        const float dx = pos.x - originPos.x;
        const float dy = pos.y - originPos.y;
        const float dz = pos.z - originPos.z;
        const float distSq = dx * dx + dy * dy + dz * dz;
        if (distSq > maxDistSq) {
            continue;
        }

        bool perceived = false;

        if (channel == WitnessChannel::DetectionOnly) {
            if (distSq <= sightDistSq && player && actor->RequestDetectionLevel(player) > 0) {
                perceived = true;
            }
        } else {
            bool losArg2 = false;
            const bool hasLos = actor->HasLineOfSight(origin, losArg2);

            if (channel == WitnessChannel::Sight || channel == WitnessChannel::SightOrHearing) {
                if (hasLos && distSq <= sightDistSq) {
                    perceived = true;
                }
            }

            if (!perceived && (channel == WitnessChannel::Hearing || channel == WitnessChannel::SightOrHearing)) {
                if (hasLos && distSq <= hearClearDistSq) {
                    perceived = true;
                } else if (!hasLos && distSq <= hearWallDistSq && player && actor->RequestDetectionLevel(player) > 0) {
                    perceived = true;
                }
            }
        }

        if (perceived) {
            witnesses.push_back(FormatFormId(actor->GetFormID()));
        }
    }

    return witnesses;
}
