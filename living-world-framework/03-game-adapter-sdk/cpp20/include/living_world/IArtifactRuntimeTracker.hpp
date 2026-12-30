#pragma once
// Runtime Artifact Tracker (M65 RemoteNpcLink) & Push-to-Talk Voice Listener (Hold-V / Gamepad Mic).
// Mirrors `plugin/src/ArtifactRuntimeTracker.h` & `plugin/src/DialogueListener.cpp`.

#include "Types.hpp"
#include <optional>
#include <string>

namespace living_world {

struct RemoteLinkDeviceState {
    std::string artifact_id;
    std::string display_name;
    EntityId attuned_npc_id;
    bool equipped = false;
    bool drawn_or_active = false;
};

class IArtifactRuntimeTracker {
public:
    virtual ~IArtifactRuntimeTracker() = default;

    virtual void RegisterRemoteLinkDevice(const RemoteLinkDeviceState& device) = 0;

    /// Returns the active `RemoteNpcLink` device if equipped AND drawn/active (routes Hold-PTT privately!).
    virtual std::optional<RemoteLinkDeviceState> GetActiveDrawnRemoteLink() const = 0;
};

class IPttVoiceListener {
public:
    virtual ~IPttVoiceListener() = default;

    /// Polled per frame:
    /// - If Hold-PTT is pressed while `GetActiveDrawnRemoteLink()` is present, routes audio PRIVATELY
    ///   ONLY to `remote_artifact_id` (zero nearby eavesdropping).
    /// - Otherwise routes audio to nearby NPCs in normal hearing radius.
    virtual void PollInput(const IArtifactRuntimeTracker& artifacts) = 0;
};

} // namespace living_world
