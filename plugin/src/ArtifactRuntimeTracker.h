#pragma once

#include "RE/Skyrim.h"
#include <mutex>
#include <optional>
#include <string>
#include <vector>

struct TrackedArtifact {
    std::string artifactId;
    std::string customName;
    RE::FormID baseFormId = 0;
    bool supportsMarkTarget = false;
    bool supportsHoldMic = false;
    std::string linkedActorId;
};

/// Thread-safe runtime registry of spawned AI artifacts in SKSE (M65-3, journal#1146, #1149).
class ArtifactRuntimeTracker {
public:
    static ArtifactRuntimeTracker* GetSingleton() {
        static ArtifactRuntimeTracker instance;
        return &instance;
    }

    void Register(const TrackedArtifact& art) {
        if (art.artifactId.empty() || art.baseFormId == 0) return;
        std::lock_guard<std::mutex> lock(mutex_);
        for (auto& existing : items_) {
            if (existing.artifactId == art.artifactId) {
                existing = art;
                return;
            }
        }
        items_.push_back(art);
    }

    void UpdateLinkedActor(const std::string& artifactId, const std::string& targetActorId) {
        std::lock_guard<std::mutex> lock(mutex_);
        for (auto& item : items_) {
            if (item.artifactId == artifactId) {
                item.linkedActorId = targetActorId;
                return;
            }
        }
    }

    bool HasInteractiveArtifacts() const {
        std::lock_guard<std::mutex> lock(mutex_);
        for (const auto& item : items_) {
            if (item.supportsMarkTarget || item.supportsHoldMic) return true;
        }
        return false;
    }

    /// Checks whether the player currently has a tracked interactive AI artifact equipped
    /// in either hand (must be called safely or with valid player pointer).
    std::optional<TrackedArtifact> FindEquippedOnPlayer(RE::PlayerCharacter* player, bool& outInLeftHand) const {
        if (!player) return std::nullopt;
        std::lock_guard<std::mutex> lock(mutex_);
        if (items_.empty()) return std::nullopt;

        auto* rightObj = player->GetEquippedObject(false);
        auto* leftObj = player->GetEquippedObject(true);
        const RE::FormID rightFid = rightObj ? rightObj->GetFormID() : 0;
        const RE::FormID leftFid = leftObj ? leftObj->GetFormID() : 0;
        if (rightFid == 0 && leftFid == 0) return std::nullopt;

        for (const auto& item : items_) {
            if (!item.supportsMarkTarget && !item.supportsHoldMic) continue;
            if (rightFid == item.baseFormId) {
                outInLeftHand = false;
                return item;
            }
            if (leftFid == item.baseFormId) {
                outInLeftHand = true;
                return item;
            }
        }
        return std::nullopt;
    }

private:
    ArtifactRuntimeTracker() = default;
    mutable std::mutex mutex_;
    std::vector<TrackedArtifact> items_;
};
