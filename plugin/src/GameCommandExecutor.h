#pragma once
#include <string>

/// Executes inbound `GameCommand` JSON payloads pushed from the Rust sidecar
/// safely on Skyrim's main game thread via `SKSE::GetTaskInterface()->AddTask` (DEV-2..DEV-5).
class GameCommandExecutor {
public:
    static GameCommandExecutor* GetSingleton();

    /// Returns true if `json` matched a command handled by this executor.
    bool DispatchCommandJson(const std::string& json);

private:
    GameCommandExecutor() = default;
    ~GameCommandExecutor() = default;
    GameCommandExecutor(const GameCommandExecutor&) = delete;
    GameCommandExecutor& operator=(const GameCommandExecutor&) = delete;

    void ExecuteLoadSave(const std::string& requestId, const std::string& saveName);
    void ExecuteShowNotification(const std::string& text);
    void ExecuteSpawnActor(const std::string& json);
    void ExecuteSpawnItem(const std::string& json);
    void ExecuteSpawnCourierNote(const std::string& json);
    void ExecuteTransferCurrency(const std::string& json);
    void ExecuteRequestPlayerConsent(const std::string& json);
    void ExecuteLookAt(const std::string& json);
    void ExecuteShowAiCostMenu(const std::string& json);
    void ExecuteNpcSpeakAmbient(const std::string& json);
};
