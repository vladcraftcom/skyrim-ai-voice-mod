#pragma once
#include <string>

/// Executes inbound `GameCommand` JSON payloads pushed from the Rust sidecar
/// safely on Skyrim's main game thread via `SKSE::GetTaskInterface()->AddTask` (DEV-2..DEV-5).
class GameCommandExecutor {
public:
    static GameCommandExecutor* GetSingleton();

    /// Installs SKSE runtime hooks (e.g. BookMenu::ProcessMessage for dynamic courier letter text).
    void InstallHooks();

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
    void ExecuteTeleportToLocation(const std::string& json);
    void ExecuteMoveNpcToPlayer(const std::string& json);
    void ExecuteSetGodMode(const std::string& json);
    void ExecuteSetPlayerState(const std::string& json);
    void ExecuteSimulateAttackNpc(const std::string& json);
    void ExecuteQueryGameState(const std::string& json);
    void ExecuteSpawnCustomItem(const std::string& json);
    void ExecuteSpawnSkirmish(const std::string& json);
};
