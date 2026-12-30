#pragma once
#include <cstdint>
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

    /// Returns true if `formId` is a registered AI-generated courier letter note form (M24-1, #447).
    bool IsRegisteredCourierNote(uint32_t formId) const;

    /// M24-5 (#463): Called on `TESActivateEvent` to toggle Activate-to-Follow herding for registered quest targets.
    bool HandleActorActivatedForHerding(uint32_t targetFormId, const std::string& targetName);

    /// M29-1 (#488): Called on `TESActivateEvent` to open native branching dialogue choices for spawned road/quest NPCs.
    bool HandleActorActivatedForBranchingDialogue(uint32_t targetFormId, const std::string& targetName);

    /// M29-2 (#540): Re-applies universal NPC mortality across currently loaded high-process actors when enabled.
    void ApplyUniversalMortalityIfEnabled();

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
    void ExecuteNpcSpeak(const std::string& json);
    void ExecuteNpcSpeakAmbient(const std::string& json);
    void ExecuteTeleportToLocation(const std::string& json);
    void ExecuteMoveNpcToPlayer(const std::string& json);
    void ExecuteApproachActor(const std::string& json);
    void ExecuteFleeFromActor(const std::string& json);
    void ExecuteApproachObject(const std::string& json);
    void ExecutePickupItem(const std::string& json);
    void ExecuteSetGodMode(const std::string& json);
    void ExecuteSetPlayerState(const std::string& json);
    void ExecuteSimulateAttackNpc(const std::string& json);
    void ExecuteQueryGameState(const std::string& json);
    void ExecuteSpawnCustomItem(const std::string& json);
    void ExecuteSpawnSkirmish(const std::string& json);
    void ExecuteBindNativeQuestSlot(const std::string& json);
    void ExecuteAdvanceNativeQuestSlot(const std::string& json);
    void ExecuteCompleteNativeQuestSlot(const std::string& json);
    void ExecuteFailNativeQuestSlot(const std::string& json);
    void ExecuteGrantSpell(const std::string& json);
    void ExecuteGrantShout(const std::string& json);
    void ExecuteGrantSkillXp(const std::string& json);
    void ExecuteGrantPerkPoints(const std::string& json);
    void ExecuteSetFollowPlayer(const std::string& json);
    void ExecuteSpawnBranchingNpc(const std::string& json);
    void ExecuteSetUniversalMortality(const std::string& json);
    void ExecuteSetTimescale(const std::string& json);
    void ExecuteWorldAction(const std::string& json);
    void ExecuteNpcAudioStreamStart(const std::string& json);
    void ExecuteNpcAudioStreamChunk(const std::string& json);
    void ExecuteNpcAudioStreamEnd(const std::string& json);
    void ExecuteDropItem(const std::string& json);
    void ExecuteTransferItem(const std::string& json);
    void ExecuteOpenNpcInventory(const std::string& json);
    void ExecuteCloseMenu(const std::string& json);
    void ExecuteSetNpcAiLease(const std::string& json);
    void ExecuteWatchActors(const std::string& json);
    void ExecuteDirectorCam(const std::string& json);
};
