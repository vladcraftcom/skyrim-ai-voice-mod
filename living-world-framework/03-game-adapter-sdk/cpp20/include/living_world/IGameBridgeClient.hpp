#pragma once
// Bidirectional WebSocket Bridge Interface (ws://127.0.0.1:17420/ws/game).
// Mirrors `plugin/src/SidecarClient.h` with zero engine-specific dependencies.

#include "Types.hpp"
#include <functional>
#include <string>

namespace living_world {

class IGameBridgeClient {
public:
    using RawCommandHandler = std::function<void(const std::string& command_type, const std::string& payload_json)>;

    virtual ~IGameBridgeClient() = default;

    virtual bool Connect(const std::string& ws_url = "ws://127.0.0.1:17420/ws/game") = 0;
    virtual void Disconnect() = 0;
    virtual bool IsConnected() const = 0;

    /// Sends any canonical `GameEvent` JSON envelope matching `01-contracts/game_event.schema.json`.
    virtual bool SendRawEvent(const std::string& event_type, const std::string& payload_json) = 0;

    /// Closed-loop acknowledgement (INV-3) for every physical `GameCommand`.
    virtual bool SendCommandAck(const CommandAckEvent& ack) = 0;

    /// Registers callback invoked on inbound `GameCommand` envelopes from the AI Core Sidecar.
    virtual void SetCommandHandler(RawCommandHandler handler) = 0;
};

} // namespace living_world
