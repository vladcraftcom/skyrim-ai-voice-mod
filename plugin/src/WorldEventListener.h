#pragma once
#include "RE/Skyrim.h"
#include "RE/T/TESActivateEvent.h"
#include "RE/T/TESCellFullyLoadedEvent.h"
#include "RE/T/TESCombatEvent.h"
#include "RE/T/TESContainerChangedEvent.h"
#include "RE/T/TESDeathEvent.h"
#include "RE/T/TESHitEvent.h"
#include "RE/T/TESQuestStageEvent.h"
#include "RE/T/TESTrackedStatsEvent.h"
#include <chrono>
#include <mutex>
#include <string>
#include <unordered_map>

class WorldEventListener :
    public RE::BSTEventSink<RE::TESHitEvent>,
    public RE::BSTEventSink<RE::TESDeathEvent>,
    public RE::BSTEventSink<RE::TESCombatEvent>,
    public RE::BSTEventSink<RE::TESQuestStageEvent>,
    public RE::BSTEventSink<RE::TESContainerChangedEvent>,
    public RE::BSTEventSink<RE::TESCellFullyLoadedEvent>,
    public RE::BSTEventSink<RE::TESActivateEvent>,
    public RE::BSTEventSink<RE::TESTrackedStatsEvent>
{
public:
    static WorldEventListener* GetSingleton();

    void RegisterAll();

    RE::BSEventNotifyControl ProcessEvent(const RE::TESHitEvent* event, RE::BSTEventSource<RE::TESHitEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESDeathEvent* event, RE::BSTEventSource<RE::TESDeathEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESCombatEvent* event, RE::BSTEventSource<RE::TESCombatEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESQuestStageEvent* event, RE::BSTEventSource<RE::TESQuestStageEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESContainerChangedEvent* event, RE::BSTEventSource<RE::TESContainerChangedEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESCellFullyLoadedEvent* event, RE::BSTEventSource<RE::TESCellFullyLoadedEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESActivateEvent* event, RE::BSTEventSource<RE::TESActivateEvent>*) override;
    RE::BSEventNotifyControl ProcessEvent(const RE::TESTrackedStatsEvent* event, RE::BSTEventSource<RE::TESTrackedStatsEvent>*) override;

private:
    WorldEventListener() = default;
    ~WorldEventListener() = default;
    WorldEventListener(const WorldEventListener&) = delete;
    WorldEventListener& operator=(const WorldEventListener&) = delete;

    static double CurrentGameHours();

    std::mutex debounceMutex_;
    std::unordered_map<uint64_t, std::chrono::steady_clock::time_point> lastHitTime_;
    std::unordered_map<uint64_t, std::chrono::steady_clock::time_point> lastDeathTime_;
    std::string lastLocationId_;
};
