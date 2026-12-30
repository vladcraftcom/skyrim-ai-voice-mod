#pragma once
#include <atomic>
#include <condition_variable>
#include <mutex>
#include <queue>
#include <string>
#include <thread>
#include <vector>

class SidecarClient {
public:
    static SidecarClient* GetSingleton();

    void Start(const std::wstring& host = L"127.0.0.1", uint16_t port = 17420, const std::wstring& path = L"/ws/game");
    void Stop();

    void SendNewGame();
    void SendNpcActivated(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& nearbyNpcs = {});
    void SendDialogueStarted(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& nearbyNpcs = {});
    void SendDialogueEnded(const std::string& npcId, double gameTimeHours);
    void SendGameTimeAdvanced(double gameTimeHours);
    void SendSessionLoad(const std::string& commitId, const std::string& saveName, const std::string& playerName = "");
    void SendLocationEntered(const std::string& locationId, double gameTimeHours);
    void SendCombatHit(const std::string& attackerId, const std::string& targetId, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses);
    void SendActorDeath(const std::string& killerId, const std::string& victimId, const std::string& victimName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses);
    void SendPlayerDied(const std::string& killerId, const std::string& locationId, double gameTimeHours);
    void SendCrimeDetected(const std::string& actorId, const std::string& crimeKind, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses, float reputationDelta);
    void SendQuestStageChanged(const std::string& questId, uint32_t stage, const std::string& locationId, double gameTimeHours, const std::string& summary, const std::vector<std::string>& witnesses, const std::string& questName = "", const std::string& questType = "", bool isCompleted = false);
    void SendBookOpened(const std::string& formId, const std::string& title, bool isCustomCourierNote, double gameTimeHours);
    void SendPerceptionSnapshotJson(const std::string& locationId, bool isInterior, double gameTimeHours, const std::string& observationsJsonArray);
    /// M68-3 (journal#1179, #1180): Pushes live active factions & BGSRelationship authority links.
    void SendAuthoritySnapshotsJson(const std::string& snapshotsJsonArray);
    /// M70-2 (journal#1197, #1199): Reports native UI menu open/close events (`GiftMenu`, `TweenMenu`, etc.).
    void SendUiMenuStateChanged(const std::string& menuName, bool isOpen);
    void SendCommandAck(const std::string& requestId, const std::string& command, bool success, const std::string& detail, const std::string& dataJson = "{}");
    /// M60-2 (journal#1068, #1071): Pushes a native SKSE watched-actor callback (`GameEvent::WatchedActorCallback`).
    void SendWatchedActorCallback(
        const std::string& planId,
        const std::string& actorId,
        const std::string& eventKind,
        const std::string& detail,
        float distanceMeters,
        const std::string& dataJson,
        double gameTimeHours);
    void SendPlayerConsentResult(const std::string& requestId, const std::string& npcId, bool accepted, const std::string& itemFormId, int amount);
    void SendSetLlmModel(const std::string& model);
    void SendRequestAiCostMenu();
    void SendSetBanterInterval(uint64_t seconds);

    // Sends `session_save` and waits briefly for `save_commit_ack` (never hangs Skyrim if sidecar is offline).
    std::string RequestSaveCommit(const std::string& saveName, double gameTimeHours, uint32_t timeoutMs = 800);

    std::string GetActiveCommitId() const;
    void SetActiveCommitId(const std::string& commitId);
    void SendPlayerJailEvent(
        const std::string& kind,
        const std::string& holdId,
        int bountyPaid,
        int daysJailed,
        double gameTimeHours,
        const std::vector<std::string>& witnesses);
    /// M29-1 (journal#488): Reports a player choice inside an orchestrator-spawned branching NPC dialogue tree.
    void SendBranchingChoiceSelected(
        const std::string& npcId,
        const std::string& treeId,
        const std::string& nodeId,
        const std::string& choiceId,
        const std::string& questHookId,
        double gameTimeHours);
    /// M65-3 (journal#1146, #1149): Reports that the player attuned/marked a target NPC with an AI artifact (e.g. Communication Staff).
    void SendArtifactBoundTarget(
        const std::string& artifactId,
        const std::string& targetActorId,
        const std::string& targetActorName);
    struct NpcInventoryItemPayload {
        std::string formId;
        std::string name;
        uint32_t count = 1;
    };
    /// M67-2 (journal#1169, INV-3): Reports an NPC's live inventory snapshot after player handover menu closes.
    void SendNpcInventoryUpdated(
        const std::string& npcId,
        const std::string& npcName,
        const std::vector<NpcInventoryItemPayload>& items);

private:
    SidecarClient() = default;
    ~SidecarClient() { Stop(); }
    SidecarClient(const SidecarClient&) = delete;
    SidecarClient& operator=(const SidecarClient&) = delete;

    void EnqueueJson(const std::string& json);
    void WorkerLoop();
    void HandleInboundMessage(const std::string& json);

    static std::string EscapeJson(const std::string& input);
    static std::string FormatStringArrayJson(const std::vector<std::string>& items);
    static std::string ExtractJsonStringField(const std::string& json, const std::string& field);
    static std::string GenerateSimpleId();

    std::wstring host_ = L"127.0.0.1";
    uint16_t port_ = 17420;
    std::wstring path_ = L"/ws/game";

    std::atomic<bool> running_{ false };
    std::thread worker_;

    mutable std::mutex queueMutex_;
    std::condition_variable queueCv_;
    std::queue<std::string> sendQueue_;

    mutable std::mutex commitMutex_;
    std::condition_variable commitCv_;
    std::string activeCommitId_;
    uint64_t saveAckSeq_{ 0 };
};
