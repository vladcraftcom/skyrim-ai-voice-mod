#pragma once
#include <atomic>
#include <chrono>
#include <string>
#include <thread>

/// Lightweight background timer that dispatches per-NPC live sight/hearing perception
/// polling onto Skyrim's main game thread via `SKSE::GetTaskInterface()->AddTask` (P-5 / journal#98).
class PerceptionPoller {
public:
    static PerceptionPoller* GetSingleton();

    void Start(uint32_t intervalMs = 1500);
    void Stop();

    /// Executes strictly on Skyrim's main game thread via TaskInterface::AddTask.
    void PollOnMainThread();

private:
    PerceptionPoller() = default;
    ~PerceptionPoller() { Stop(); }
    PerceptionPoller(const PerceptionPoller&) = delete;
    PerceptionPoller& operator=(const PerceptionPoller&) = delete;

    std::atomic<bool> running_{ false };
    std::atomic<bool> taskInFlight_{ false };
    uint32_t intervalMs_{ 1500 };
    std::thread worker_;

    std::string lastSignature_;
    std::chrono::steady_clock::time_point lastSendTime_{};
};
