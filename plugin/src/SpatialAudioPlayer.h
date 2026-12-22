#pragma once

#include <RE/Skyrim.h>
#include <atomic>
#include <cstdint>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_set>
#include <vector>

/// 3D spatialized WAV playback engine for Skyrim SE using Windows XAudio2 + X3DAudio (M28-3 / journal#567).
/// Anchors synthesized NPC speech WAV files to the speaking `RE::Actor`'s 3D world coordinates
/// relative to the player's camera orientation, with graceful non-spatial stereo fallback.
class SpatialAudioPlayer {
public:
    struct Vec3 {
        float x = 0.0f;
        float y = 0.0f;
        float z = 0.0f;
    };

    struct SpatialSnapshot {
        bool hasEmitter = false;
        Vec3 emitterPos{};
        Vec3 listenerPos{};
        Vec3 listenerFront{0.0f, 1.0f, 0.0f};
        Vec3 listenerTop{0.0f, 0.0f, 1.0f};
    };

    static SpatialAudioPlayer* GetSingleton();

    /// Queues a PCM RIFF `.wav` file anchored to `actorFormId` (RefID or BaseID) onto the
    /// strictly serialized 1-voice-at-a-time FIFO queue (M35-1 / journal#648).
    /// `priority = true` (1-on-1 player dialogue) drops stale queued ambient chatter so player
    /// dialogue plays immediately next without overlapping voices.
    /// When `requestId` is non-empty, emits a `CommandAck` (`command="audio_finished"`) to the
    /// Rust sidecar once this WAV finishes playing (or is skipped/fails), replacing blind sleeps.
    bool PlayWavForActor(RE::FormID actorFormId, const std::string& wavPath, bool spatial3d = true, bool priority = false, const std::string& subtitleText = {}, RE::FormID listenerFormId = 0, const std::string& requestId = {});

    /// Returns true if `actorFormId` is currently speaking or listening in an active voice playback.
    bool IsActorSpeaking(RE::FormID actorFormId) const;

    /// Marks an actor as actively walking to an ActionGraph goal (`req_ag_app_*`) so
    /// speaking stance refresh never cancels `PathToReference` with `StopMoving` / `kMovementBlocked`.
    void SetActorWalkingToGoal(RE::FormID actorFormId, bool walking);
    bool IsActorWalkingToGoal(RE::FormID actorFormId) const;

    /// M39-3 (journal#723, #726): Live chunked 24kHz 16-bit mono PCM 3D spatial streaming API.
    /// Starts an XAudio2 streaming voice immediately (preempting stale ambient when `priority=true`).
    bool BeginStream(const std::string& streamId, RE::FormID actorFormId, uint32_t sampleRate = 24000, bool spatial3d = true, bool priority = true, const std::string& subtitleText = {});
    bool PushStreamChunk(const std::string& streamId, std::vector<uint8_t> pcmBytes);
    void EndStream(const std::string& streamId, const std::string& finalSubtitle = {});

    /// Stops all active voices and shuts down the XAudio2 worker thread cleanly.
    void Shutdown();

    /// Helper callable on Skyrim's main thread to snapshot emitter + listener 3D vectors.
    static SpatialSnapshot CaptureSpatialSnapshotOnMainThread(RE::FormID actorFormId);

private:
    SpatialAudioPlayer() = default;
    ~SpatialAudioPlayer();
    SpatialAudioPlayer(const SpatialAudioPlayer&) = delete;
    SpatialAudioPlayer& operator=(const SpatialAudioPlayer&) = delete;

    struct PlaybackRequest {
        RE::FormID actorFormId = 0;
        RE::FormID listenerFormId = 0;
        std::string requestId;
        std::string wavPath;
        std::string subtitleText;
        bool spatial3d = true;
        bool priority = false;
        SpatialSnapshot initialSnapshot;
    };

    struct PendingStream {
        std::string streamId;
        RE::FormID actorFormId = 0;
        uint32_t sampleRate = 24000;
        std::string subtitleText;
        bool subtitleShown = false;
        bool spatial3d = true;
        bool priority = true;
        SpatialSnapshot initialSnapshot;
        std::deque<std::vector<uint8_t>> chunks;
        bool eof = false;
        bool started = false;
        bool loggedFirstChunk = false;
        size_t chunksSubmitted = 0;
    };

    void EnsureWorkerStarted();
    void WorkerLoop();

    std::mutex queueMutex_;
    std::deque<PlaybackRequest> pendingQueue_;
    std::deque<std::shared_ptr<PendingStream>> pendingStreams_;
    std::atomic<bool> running_{false};
    std::atomic<RE::FormID> activeSpeakerFormId_{0};
    std::atomic<RE::FormID> activeListenerFormId_{0};
    mutable std::mutex walkMutex_;
    std::unordered_set<RE::FormID> activeWalkActors_;
    std::thread workerThread_;
};
