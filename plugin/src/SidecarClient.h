#pragma once
#include <atomic>
#include <condition_variable>
#include <mutex>
#include <queue>
#include <string>
#include <thread>

class SidecarClient {
public:
    static SidecarClient* GetSingleton();

    void Start(const std::wstring& host = L"127.0.0.1", uint16_t port = 17420, const std::wstring& path = L"/ws/game");
    void Stop();

    void SendNewGame();
    void SendNpcActivated(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours);
    void SendDialogueStarted(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours);
    void SendGameTimeAdvanced(double gameTimeHours);
    void SendSessionLoad(const std::string& commitId, const std::string& saveName);

    // Sends `session_save` and waits briefly for `save_commit_ack` (never hangs Skyrim if sidecar is offline).
    std::string RequestSaveCommit(const std::string& saveName, double gameTimeHours, uint32_t timeoutMs = 800);

    std::string GetActiveCommitId() const;
    void SetActiveCommitId(const std::string& commitId);

private:
    SidecarClient() = default;
    ~SidecarClient() { Stop(); }
    SidecarClient(const SidecarClient&) = delete;
    SidecarClient& operator=(const SidecarClient&) = delete;

    void EnqueueJson(const std::string& json);
    void WorkerLoop();
    void HandleInboundMessage(const std::string& json);

    static std::string EscapeJson(const std::string& input);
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
