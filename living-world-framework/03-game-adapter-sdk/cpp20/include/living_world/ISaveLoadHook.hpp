#pragma once
// Save/Load & Session Lifecycle Hook (Save-Branching Commit DAG).
// Mirrors `plugin/src/main.cpp` (`OnSaveGame`/`OnLoadGame`/`OnRevertGame`).

#include "Types.hpp"
#include <optional>
#include <string>

namespace living_world {

class ISaveLoadHook {
public:
    virtual ~ISaveLoadHook() = default;

    virtual void OnNewGame(const std::string& game_id, const std::string& world_pack) = 0;

    /// Must request a `CommitId` from Sidecar (`session_save` -> `save_commit_ack`) and persist it in the game save.
    virtual CommitId OnSaveGame(const std::string& save_name, double game_time_hours) = 0;

    /// Rewinds the Knowledge Graph DAG to `commit_id` (INV-1: zero future-memory leak across reloads).
    virtual void OnLoadGame(const CommitId& commit_id, const std::string& save_name, const std::optional<std::string>& player_name) = 0;

    /// Clears all active AI leases, watches, and audio queues on load/main-menu revert.
    virtual void OnRevertGame() = 0;
};

} // namespace living_world
