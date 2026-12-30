#pragma once
// Minimal Skeleton showing how a S.T.A.L.K.E.R. 2 (UE5) or The Witcher 3 (REDengine)
// plugin implements the canonical Living World AI Framework SDK interfaces.
// Compiles standalone as pure C++20 with zero engine headers.

#include "living_world/IActionExecutor.hpp"
#include "living_world/IArtifactRuntimeTracker.hpp"
#include "living_world/IGameBridgeClient.hpp"
#include "living_world/INpcWatchManager.hpp"
#include "living_world/IPerceptionPoller.hpp"
#include "living_world/ISpatialAudioPlayer.hpp"

namespace living_world::examples {

/// Example mapping for Unreal Engine 5 (e.g., S.T.A.L.K.E.R. 2: ZoneVoice):
/// - IPerceptionPoller -> UWorld actor sphere overlap + FVector / 100.0f meters (`world_pos_meters`)
/// - IActionExecutor   -> AAIController::MoveToActor + A-Life 2.0 squad tether (`SetFollowPlayer`)
/// - ISpatialAudioPlayer -> UAudioComponent attached to USkeletalMeshComponent head socket
/// - IArtifactRuntimeTracker -> Encrypted Walkie-Talkie / PDA Radio (`RemoteNpcLink`)
class Ue5ActionExecutorStub : public IActionExecutor {
public:
    CommandAckEvent ExecuteApproachActor(const ApproachActorCommand& cmd) override {
        return {cmd.request_id, "approach_actor", true, "ue5_stub_move_to_actor", "{}"};
    }
    CommandAckEvent ExecutePickupItem(const std::string& req, const EntityId&, const EntityId&) override {
        return {req, "pickup_item", true, "ue5_stub_pickup", "{}"};
    }
    CommandAckEvent ExecuteTransferItem(const TransferItemCommand& cmd) override {
        return {cmd.request_id, "transfer_item", true, "ue5_stub_transfer", "{}"};
    }
    CommandAckEvent ExecuteOpenNpcInventory(const std::string& req, const EntityId&) override {
        return {req, "open_npc_inventory", true, "ue5_stub_trade_widget", "{}"};
    }
    CommandAckEvent ExecuteCloseMenu(const std::string& req, const std::string&) override {
        return {req, "close_menu", true, "ue5_stub_close_widget", "{}"};
    }
    CommandAckEvent ExecuteCraftCustomItem(const SpawnCustomItemCommand& cmd) override {
        return {cmd.request_id, "spawn_custom_item", true, "ue5_stub_technician_craft", "{}"};
    }
    CommandAckEvent ExecuteSetFollowPlayer(const FollowPlayerCommand& cmd) override {
        return {cmd.request_id, "set_follow_player", true, "ue5_stub_squad_tether", "{}"};
    }
};

} // namespace living_world::examples
