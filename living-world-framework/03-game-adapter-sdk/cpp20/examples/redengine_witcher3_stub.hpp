#pragma once
// Minimal Skeleton showing how The Witcher 3 (REDengine / RED4ext) implements the
// canonical Living World AI Framework SDK interfaces.
// Compiles standalone as pure C++20 with zero engine headers.

#include "living_world/IActionExecutor.hpp"
#include "living_world/IArtifactRuntimeTracker.hpp"
#include "living_world/IGameBridgeClient.hpp"
#include "living_world/INpcWatchManager.hpp"
#include "living_world/IPerceptionPoller.hpp"
#include "living_world/ISaveLoadHook.hpp"
#include "living_world/ISpatialAudioPlayer.hpp"
#include "living_world/IUiMenuMonitor.hpp"
#include "living_world/IWorldEventBridge.hpp"

namespace living_world::examples {

/// Example mapping for The Witcher 3 (REDengine):
/// - IPerceptionPoller       -> CWorld / CNewNPC proximity query (`world_pos_meters`, Novigrad/White Orchard hubs)
/// - IAsyncMessageRenderer   -> Notice Board / Messenger Letter (`SpawnCourierNote` -> `BookOpened`)
/// - IArtifactRuntimeTracker -> Attunable Megascope / Xenovox (`RemoteNpcLink` private PTT channel)
/// - ISpatialAudioPlayer     -> Wwise 3D Emitter attached to NPC head bone
class RedEngineWitcher3Stub : public IAsyncMessageRenderer, public IUiMenuMonitor {
public:
    CommandAckEvent DeliverAsyncMessage(const AsyncMessageCommand& cmd) override {
        return {cmd.request_id, "spawn_courier_note", true, "redengine_notice_board_letter_delivered", "{}"};
    }
    void SetMessageOpenedCallback(MessageOpenedCallback) override {}
    bool IsBlockingMenuOpen() const override { return false; }
    void SetMenuStateCallback(MenuStateCallback) override {}
    bool CloseMenu(const std::string&) override { return true; }
    void ShowNotification(const std::string&) override {}
    void RequestPlayerConsent(const std::string&, const EntityId&, const std::string&) override {}
};

} // namespace living_world::examples
