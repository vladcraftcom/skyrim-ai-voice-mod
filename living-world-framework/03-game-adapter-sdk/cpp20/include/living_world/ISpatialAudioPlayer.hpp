#pragma once
// Serialized 3D Spatial Audio & Lip-Sync Player Interface (M35 + journal#1062 pre-synthesis).
// Mirrors `plugin/src/AudioDeviceManager.h` with zero engine-specific dependencies.

#include "Types.hpp"

namespace living_world {

class ISpatialAudioPlayer {
public:
    virtual ~ISpatialAudioPlayer() = default;

    /// Enqueues a pre-synthesized 24kHz/48kHz WAV for 3D positional playback attached to `cmd.npc_id`.
    virtual bool EnqueueSpeech(const SpatialSpeechCommand& cmd) = 0;

    /// Streaming PCM16 path (used when `StreamingVoicePort` / OpenAI Realtime is active).
    virtual bool StartStream(const EntityId& npc_id, uint32_t sample_rate_hz) = 0;
    virtual bool PushStreamChunk(const EntityId& npc_id, const uint8_t* pcm16_le, size_t byte_len) = 0;
    virtual void EndStream(const EntityId& npc_id) = 0;

    virtual bool IsSpeaking(const EntityId& npc_id) const = 0;
};

} // namespace living_world
