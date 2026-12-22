#pragma once
#include "RE/Skyrim.h"
#include <atomic>
#include <chrono>
#include <cstdint>
#include <mutex>
#include <string>
#include <unordered_map>

/// M60-2 (journal#1067, #1068, #1071): Bidirectional SKSE-Native NPC Watch & Callback Manager.
///
/// Tracks actively watched NPCs registered by Rust ActionGraph (`GameCommand::WatchActors`) and
/// pushes native Creation Engine events (`GameEvent::WatchedActorCallback`) over WebSocket in O(1):
/// - Zero-hook `RE::ScriptEventSourceHolder` sinks (`TESFurnitureEvent`, `TESActorLocationChangeEvent`,
///   `TESCombatEvent`, `TESEnterBleedoutEvent`, `TESDeathEvent`, `TESActivateEvent`,
///   `TESContainerChangedEvent`, `TESTopicInfoEvent`).
/// - Version-independent vtable hook on `RE::VTABLE_MovementControllerNPC[0]` slot `0x14`
///   (`OnMessageDispatched`, binary-verified `VA=0x140798FA0` in SkyrimSE 1.7.104.0).
class NpcWatchManager
    : public RE::BSTEventSink<RE::TESFurnitureEvent>
    , public RE::BSTEventSink<RE::TESActorLocationChangeEvent>
    , public RE::BSTEventSink<RE::TESCombatEvent>
    , public RE::BSTEventSink<RE::TESEnterBleedoutEvent>
    , public RE::BSTEventSink<RE::TESDeathEvent>
    , public RE::BSTEventSink<RE::TESActivateEvent>
    , public RE::BSTEventSink<RE::TESContainerChangedEvent>
    , public RE::BSTEventSink<RE::TESTopicInfoEvent>
{
public:
    static NpcWatchManager* GetSingleton();

    /// Registers all native `ScriptEventSourceHolder` sinks and installs the
    /// `MovementControllerNPC::OnMessageDispatched` vtable hook.
    void Install();

    /// Registers or updates watched actors for `planId`, or clears them when `phase == "clear"`.
    /// When `resetToIdle` is true (and actor is alive & non-combat), stops movement, exits furniture/sneak/idle
    /// animations, and pushes a native `state_snapshot` callback back to Rust.
    void UpdateWatch(
        const std::string& planId,
        const std::string& phase,
        RE::FormID primaryFormId,
        RE::FormID targetFormId,
        RE::FormID nextFormId,
        bool resetToIdle = false);

    /// Clears all watched actor registrations (e.g. on save revert/load).
    void ClearAll();

    /// Called by `VanillaAiInterceptor` when a vanilla package was blocked for an actor.
    void NotifyPackageIntercepted(RE::FormID actorFid, const char* hookName);

    // RE::BSTEventSink overrides
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESFurnitureEvent* a_event,
        RE::BSTEventSource<RE::TESFurnitureEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESActorLocationChangeEvent* a_event,
        RE::BSTEventSource<RE::TESActorLocationChangeEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESCombatEvent* a_event,
        RE::BSTEventSource<RE::TESCombatEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESEnterBleedoutEvent* a_event,
        RE::BSTEventSource<RE::TESEnterBleedoutEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESDeathEvent* a_event,
        RE::BSTEventSource<RE::TESDeathEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESActivateEvent* a_event,
        RE::BSTEventSource<RE::TESActivateEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESContainerChangedEvent* a_event,
        RE::BSTEventSource<RE::TESContainerChangedEvent>* a_source) override;
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESTopicInfoEvent* a_event,
        RE::BSTEventSource<RE::TESTopicInfoEvent>* a_source) override;

private:
    struct WatchEntry {
        std::string planId;
        std::string phase;
        RE::FormID primaryFormId{ 0 };
        RE::FormID targetFormId{ 0 };
        RE::FormID nextFormId{ 0 };
        std::string role; // "primary", "target", "next"
    };

    NpcWatchManager() = default;
    ~NpcWatchManager() = default;
    NpcWatchManager(const NpcWatchManager&) = delete;
    NpcWatchManager& operator=(const NpcWatchManager&) = delete;

    bool LookupWatch(RE::FormID actorFid, WatchEntry& outEntry) const;
    bool ShouldEmitDebounced(RE::FormID actorFid, const std::string& eventKind, int cooldownMs);
    void EmitForWatchedActor(
        RE::FormID actorFid,
        const WatchEntry& entry,
        const std::string& eventKind,
        const std::string& detail,
        float distanceMeters,
        const std::string& dataJson);

    static void HookedOnMessageDispatched(RE::MovementControllerNPC* a_this, RE::MovementMessage* a_message);
    using OnMessageDispatched_t = void(*)(RE::MovementControllerNPC*, RE::MovementMessage*);
    static inline OnMessageDispatched_t origOnMessageDispatched_{ nullptr };

    std::atomic<bool> installed_{ false };
    std::atomic<bool> hasWatchedActors_{ false };
    mutable std::mutex mutex_;
    std::unordered_map<RE::FormID, WatchEntry> watchedActors_;
    std::unordered_map<RE::FormID, std::string> movementLockedPlans_;
    std::unordered_map<std::string, std::chrono::steady_clock::time_point> debounce_;
};
