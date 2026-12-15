#pragma once

#include <RE/Skyrim.h>
#include <atomic>
#include <cstdint>
#include <deque>
#include <mutex>
#include <string>
#include <thread>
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
    bool PlayWavForActor(RE::FormID actorFormId, const std::string& wavPath, bool spatial3d = true, bool priority = false);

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
        std::string wavPath;
        bool spatial3d = true;
        bool priority = false;
        SpatialSnapshot initialSnapshot;
    };

    void EnsureWorkerStarted();
    void WorkerLoop();

    std::mutex queueMutex_;
    std::deque<PlaybackRequest> pendingQueue_;
    std::atomic<bool> running_{false};
    std::thread workerThread_;
};
