#include "NpcWatchManager.h"
#include "SidecarClient.h"
#include "VanillaAiInterceptor.h"
#include "WitnessResolver.h"
#include "RE/C/Calendar.h"
#include "RE/M/MovementControllerNPC.h"
#include "RE/M/MovementMessage.h"
#include "RE/S/ScriptEventSourceHolder.h"
#include "SKSE/SKSE.h"
#include "SKSE/Logger.h"
#include <cmath>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <sstream>
#include <vector>

namespace {
    constexpr float kSkyrimUnitsPerMeter = 70.0f;

    void WriteWatchLog(const std::string& msg) {
        try {
            const char* home = std::getenv("USERPROFILE");
            if (!home) return;
            auto path = std::filesystem::path(home) / "Documents" / "My Games" /
                "Skyrim Special Edition" / "SKSE" / "SkyrimAIVoiceMod_debug.txt";
            std::ofstream file(path, std::ios::app);
            if (file.is_open()) {
                file << "NpcWatchManager: " << msg << std::endl;
            }
        } catch (...) {
        }
    }

    double CurrentGameHours() {
        if (auto* cal = RE::Calendar::GetSingleton()) {
            return static_cast<double>(cal->GetHoursPassed());
        }
        return 0.0;
    }

    float ComputeActorDistanceMeters(RE::FormID aFid, RE::FormID bFid) {
        if (aFid == 0 || bFid == 0 || aFid == bFid) {
            return -1.0f;
        }
        auto* aForm = RE::TESForm::LookupByID(aFid);
        auto* bForm = RE::TESForm::LookupByID(bFid);
        auto* aRef = aForm ? aForm->As<RE::TESObjectREFR>() : nullptr;
        auto* bRef = bForm ? bForm->As<RE::TESObjectREFR>() : nullptr;
        if (!aRef || !bRef) {
            return -1.0f;
        }
        const auto posA = aRef->GetPosition();
        const auto posB = bRef->GetPosition();
        const float dx = posA.x - posB.x;
        const float dy = posA.y - posB.y;
        const float dz = posA.z - posB.z;
        return std::sqrt(dx * dx + dy * dy + dz * dz) / kSkyrimUnitsPerMeter;
    }

    // Cached vtable addresses for O(1) movement message classification (zero RTTI overhead).
    std::uintptr_t g_vtPathComplete = 0;
    std::uintptr_t g_vtPathFailed = 0;
    std::uintptr_t g_vtBlocked = 0;
    std::uintptr_t g_vtActorCollision = 0;
    std::uintptr_t g_vtApproachingDoor = 0;
}

NpcWatchManager* NpcWatchManager::GetSingleton() {
    static NpcWatchManager instance;
    return &instance;
}

void NpcWatchManager::Install() {
    if (installed_.exchange(true)) {
        return;
    }

    if (auto* holder = RE::ScriptEventSourceHolder::GetSingleton()) {
        holder->GetEventSource<RE::TESFurnitureEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESActorLocationChangeEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESCombatEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESEnterBleedoutEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESDeathEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESActivateEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESContainerChangedEvent>()->AddEventSink(this);
        holder->GetEventSource<RE::TESTopicInfoEvent>()->AddEventSink(this);
        WriteWatchLog("Registered 8 native ScriptEventSourceHolder sinks (Furniture, Location, Combat, Bleedout, Death, Activate, Container, TopicInfo)");
    } else {
        WriteWatchLog("WARN: ScriptEventSourceHolder unavailable during Install()");
    }

    // Resolve movement message vtables for O(1) classification inside HookedOnMessageDispatched.
    try {
        g_vtPathComplete = RE::VTABLE_MovementMessagePathComplete[0].address();
        g_vtPathFailed = RE::VTABLE_MovementMessagePathFailed[0].address();
        g_vtBlocked = RE::VTABLE_MovementMessageBlocked[0].address();
        g_vtActorCollision = RE::VTABLE_MovementMessageActorCollision[0].address();
        g_vtApproachingDoor = RE::VTABLE_MovementMessageApproachingDoor[0].address();

        REL::Relocation<std::uintptr_t> vtbl{ RE::VTABLE_MovementControllerNPC[0] };
        origOnMessageDispatched_ = reinterpret_cast<OnMessageDispatched_t>(
            vtbl.write_vfunc(0x14, reinterpret_cast<std::uintptr_t>(&HookedOnMessageDispatched)));
        WriteWatchLog("Installed MovementControllerNPC::OnMessageDispatched vtable hook (slot 0x14)");
    } catch (...) {
        WriteWatchLog("WARN: Failed to install MovementControllerNPC::OnMessageDispatched vtable hook");
    }
}

void NpcWatchManager::UpdateWatch(
    const std::string& planId,
    const std::string& phase,
    RE::FormID primaryFormId,
    RE::FormID targetFormId,
    RE::FormID nextFormId,
    bool resetToIdle)
{
    WatchEntry snapshotEntry;
    RE::FormID snapshotFid = 0;
    std::vector<RE::FormID> toUnlockMovement;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        // First remove any prior entries belonging to this planId
        for (auto it = watchedActors_.begin(); it != watchedActors_.end(); ) {
            if (it->second.planId == planId) {
                it = watchedActors_.erase(it);
            } else {
                ++it;
            }
        }
        // Release any dialogue movement locks owned by this plan when leaving `communicating`
        if (phase != "communicating") {
            for (auto it = movementLockedPlans_.begin(); it != movementLockedPlans_.end(); ) {
                if (it->second == planId) {
                    toUnlockMovement.push_back(it->first);
                    it = movementLockedPlans_.erase(it);
                } else {
                    ++it;
                }
            }
        }

        if (phase != "clear") {
            auto addActor = [&](RE::FormID fid, const char* role) {
                if (fid == 0) return;
                WatchEntry entry;
                entry.planId = planId;
                entry.phase = phase;
                entry.primaryFormId = primaryFormId;
                entry.targetFormId = targetFormId;
                entry.nextFormId = nextFormId;
                entry.role = role;
                watchedActors_[fid] = std::move(entry);
            };
            addActor(nextFormId, "next");
            addActor(targetFormId, "target");
            addActor(primaryFormId, "primary");

            snapshotFid = (phase == "handoff_ready" && nextFormId != 0) ? nextFormId : primaryFormId;
            if (snapshotFid != 0) {
                auto it = watchedActors_.find(snapshotFid);
                if (it != watchedActors_.end()) {
                    snapshotEntry = it->second;
                }
            }
        }

        hasWatchedActors_.store(!watchedActors_.empty(), std::memory_order_release);

        std::ostringstream oss;
        oss << "WatchActors plan=" << planId << " phase=" << phase
            << " primary=" << WitnessResolver::FormatFormId(primaryFormId)
            << " target=" << WitnessResolver::FormatFormId(targetFormId)
            << " next=" << WitnessResolver::FormatFormId(nextFormId)
            << " reset_to_idle=" << (resetToIdle ? "true" : "false")
            << " active_watched=" << watchedActors_.size();
        WriteWatchLog(oss.str());
    }

    // Release any dialogue movement locks from previous communicating phase
    for (RE::FormID unlockFid : toUnlockMovement) {
        if (auto* act = RE::TESForm::LookupByID<RE::Actor>(unlockFid); act && !act->IsDead()) {
            auto& rt = act->GetActorRuntimeData();
            rt.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
        }
    }

    // Event-driven dialogue halt: when Rust signals `phase == "communicating"`, immediately halt
    // locomotion on BOTH primary and target actors and turn them to face each other so the walker
    // never keeps pushing into the listener during dialogue (journal#1079).
    if (phase == "communicating") {
        auto stopActorForDialogue = [&](RE::FormID fid) -> RE::Actor* {
            if (fid == 0 || fid == 0x14) return nullptr;
            auto* act = RE::TESForm::LookupByID<RE::Actor>(fid);
            if (!act || act->IsDead() || act->IsInCombat()) return nullptr;
            const bool isSeated = (act->AsActorState() && act->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
            if (!isSeated) {
                VanillaAiInterceptor::ScopedBypass bypass;
                act->EndInterruptPackage(true);
                act->StopMoving(0.0f);
                if (act->IsSneaking()) {
                    act->NotifyAnimationGraph("SneakStop");
                }
                act->NotifyAnimationGraph("IdleStop");
                act->InitiateDoNothingPackage();
                auto& rt = act->GetActorRuntimeData();
                rt.boolFlags.set(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                {
                    std::lock_guard<std::mutex> lock(mutex_);
                    movementLockedPlans_[fid] = planId;
                }
            }
            return act;
        };
        auto* pAct = stopActorForDialogue(primaryFormId);
        auto* tAct = stopActorForDialogue(targetFormId);
        if (pAct && tAct) {
            const auto pPos = pAct->GetPosition();
            const auto tPos = tAct->GetPosition();
            const float dx = tPos.x - pPos.x;
            const float dy = tPos.y - pPos.y;
            if ((dx * dx + dy * dy) > 1.0f) {
                if (!pAct->GetOccupiedFurniture().get()) {
                    pAct->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(dx, dy) });
                }
                if (!tAct->GetOccupiedFurniture().get()) {
                    tAct->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(-dx, -dy) });
                }
            }
        }
    }

    // M60 (journal#1079): Read live Creation Engine ActorState & optionally reset NPC cleanly to IDLE
    // before activating the Action Graph segment or handoff continuation.
    if (phase != "clear" && snapshotFid != 0) {
        if (auto* form = RE::TESForm::LookupByID(snapshotFid)) {
            if (auto* actor = form->As<RE::Actor>()) {
                const bool inCombat = actor->IsInCombat();
                const bool isDead = actor->IsDead();
                const bool isSneaking = actor->IsSneaking();
                const bool inFurniture = static_cast<bool>(actor->GetOccupiedFurniture().get());
                const int sitState = actor->AsActorState()
                    ? static_cast<int>(actor->AsActorState()->GetSitSleepState())
                    : 0;
                const int weaponState = actor->AsActorState()
                    ? static_cast<int>(actor->AsActorState()->GetWeaponState())
                    : 0;
                const int pkgType = actor->GetCurrentPackage()
                    ? static_cast<int>(actor->GetCurrentPackage()->packData.packType.get())
                    : -1;

                bool idleResetApplied = false;
                if (resetToIdle && !isDead && !inCombat) {
                    VanillaAiInterceptor::ScopedBypass bypass;
                    if (sitState != 0) {
                        // Clean furniture exit ONLY when actually seated (sitState != kNormal).
                        // Never trigger InitiateGetUpPackage on stale GetOccupiedFurniture() when sitState == 0!
                        actor->InitiateGetUpPackage();
                    } else {
                        actor->StopMoving(0.0f);
                        if (isSneaking) {
                            actor->NotifyAnimationGraph("SneakStop");
                        }
                        actor->NotifyAnimationGraph("IdleStop");
                        actor->InitiateDoNothingPackage();
                    }
                    idleResetApplied = true;
                }

                std::ostringstream data;
                data << "{\"role\":\"" << snapshotEntry.role << "\""
                     << ",\"phase\":\"" << phase << "\""
                     << ",\"in_combat\":" << (inCombat ? "true" : "false")
                     << ",\"is_dead\":" << (isDead ? "true" : "false")
                     << ",\"is_sneaking\":" << (isSneaking ? "true" : "false")
                     << ",\"in_furniture\":" << (inFurniture ? "true" : "false")
                     << ",\"sit_sleep_state\":" << sitState
                     << ",\"weapon_state\":" << weaponState
                     << ",\"pkg_type\":" << pkgType
                     << ",\"idle_reset_applied\":" << (idleResetApplied ? "true" : "false")
                     << "}";
                EmitForWatchedActor(
                    snapshotFid,
                    snapshotEntry,
                    "state_snapshot",
                    idleResetApplied ? "state_snapshot+idle_reset" : "state_snapshot",
                    ComputeActorDistanceMeters(snapshotEntry.primaryFormId, snapshotEntry.targetFormId),
                    data.str());
            }
        }
    }
}

void NpcWatchManager::ClearAll() {
    std::lock_guard<std::mutex> lock(mutex_);
    watchedActors_.clear();
    movementLockedPlans_.clear();
    debounce_.clear();
    hasWatchedActors_.store(false, std::memory_order_release);
}

bool NpcWatchManager::LookupWatch(RE::FormID actorFid, WatchEntry& outEntry) const {
    if (actorFid == 0 || !hasWatchedActors_.load(std::memory_order_acquire)) {
        return false;
    }
    std::lock_guard<std::mutex> lock(mutex_);
    auto it = watchedActors_.find(actorFid);
    if (it == watchedActors_.end()) {
        return false;
    }
    outEntry = it->second;
    return true;
}

bool NpcWatchManager::ShouldEmitDebounced(RE::FormID actorFid, const std::string& eventKind, int cooldownMs) {
    if (cooldownMs <= 0) {
        return true;
    }
    const auto now = std::chrono::steady_clock::now();
    const std::string key = std::to_string(actorFid) + ":" + eventKind;
    std::lock_guard<std::mutex> lock(mutex_);
    auto it = debounce_.find(key);
    if (it != debounce_.end() &&
        std::chrono::duration_cast<std::chrono::milliseconds>(now - it->second).count() < cooldownMs) {
        return false;
    }
    debounce_[key] = now;
    return true;
}

void NpcWatchManager::EmitForWatchedActor(
    RE::FormID actorFid,
    const WatchEntry& entry,
    const std::string& eventKind,
    const std::string& detail,
    float distanceMeters,
    const std::string& dataJson)
{
    const std::string actorHex = WitnessResolver::FormatFormId(actorFid);
    SidecarClient::GetSingleton()->SendWatchedActorCallback(
        entry.planId,
        actorHex,
        eventKind,
        detail,
        distanceMeters,
        dataJson,
        CurrentGameHours());
    WriteWatchLog("Callback -> plan=" + entry.planId + " actor=" + actorHex +
        " role=" + entry.role + " event=" + eventKind + " detail=" + detail);
}

void NpcWatchManager::NotifyPackageIntercepted(RE::FormID actorFid, const char* hookName) {
    WatchEntry entry;
    if (!LookupWatch(actorFid, entry)) {
        return;
    }
    if (!ShouldEmitDebounced(actorFid, "package_intercepted", 3000)) {
        return;
    }
    EmitForWatchedActor(
        actorFid,
        entry,
        "package_intercepted",
        hookName ? std::string(hookName) : "vanilla_package",
        ComputeActorDistanceMeters(entry.primaryFormId, entry.targetFormId),
        "{\"role\":\"" + entry.role + "\"}");
}

void NpcWatchManager::HookedOnMessageDispatched(RE::MovementControllerNPC* a_this, RE::MovementMessage* a_message) {
    // Classify & capture message fields BEFORE calling origOnMessageDispatched_ (which may release
    // the intrusive-refcounted MovementMessage!). Also NEVER call TESForm::LookupByID from Skyrim's
    // background movement thread — defer emission to SKSE::GetTaskInterface()->AddTask on the main thread.
    const char* kind = nullptr;
    int debounceMs = 0;
    std::uint32_t rawType = 0;
    RE::FormID fid = 0;
    WatchEntry entry;
    bool shouldEmit = false;

    auto* self = GetSingleton();
    if (self->hasWatchedActors_.load(std::memory_order_acquire) && a_this && a_message && a_this->actor) {
        fid = a_this->actor->GetFormID();
        if (self->LookupWatch(fid, entry) && entry.phase == "approaching") {
            const std::uintptr_t msgVt = *reinterpret_cast<std::uintptr_t*>(a_message);
            if (msgVt == g_vtPathComplete) {
                kind = "path_complete";
                debounceMs = 250;
            } else if (msgVt == g_vtPathFailed) {
                kind = "path_failed";
                debounceMs = 500;
            } else if (msgVt == g_vtBlocked) {
                kind = "blocked";
                debounceMs = 1500;
            } else if (msgVt == g_vtActorCollision) {
                kind = "actor_collision";
                debounceMs = 1500;
            } else if (msgVt == g_vtApproachingDoor) {
                kind = "approaching_door";
                debounceMs = 2000;
            }
            if (kind && self->ShouldEmitDebounced(fid, kind, debounceMs)) {
                rawType = a_message->GetType();
                shouldEmit = true;
            }
        }
    }

    if (origOnMessageDispatched_) {
        origOnMessageDispatched_(a_this, a_message);
    }

    if (shouldEmit && kind) {
        std::string kindStr(kind);
        if (auto* ti = SKSE::GetTaskInterface()) {
            ti->AddTask([self, fid, entry, kindStr, rawType]() {
                const float dist = ComputeActorDistanceMeters(entry.primaryFormId, entry.targetFormId);
                self->EmitForWatchedActor(
                    fid,
                    entry,
                    kindStr,
                    std::string("MovementControllerNPC::") + kindStr,
                    dist,
                    "{\"role\":\"" + entry.role + "\",\"msg_type\":" + std::to_string(rawType) + "}");
            });
        }
    }
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESFurnitureEvent* a_event,
    RE::BSTEventSource<RE::TESFurnitureEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->actor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->actor->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const bool exited = a_event->type.get() == RE::TESFurnitureEvent::FurnitureEventType::kExit;
    const std::string kind = exited ? "furniture_exited" : "furniture_entered";
    if (!ShouldEmitDebounced(fid, kind, 300)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const std::string furnName = (a_event->targetFurniture && a_event->targetFurniture->GetName())
        ? a_event->targetFurniture->GetName()
        : "furniture";
    EmitForWatchedActor(
        fid,
        entry,
        kind,
        furnName,
        ComputeActorDistanceMeters(entry.primaryFormId, entry.targetFormId),
        "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESActorLocationChangeEvent* a_event,
    RE::BSTEventSource<RE::TESActorLocationChangeEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->actor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->actor->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "location_changed", 1000)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const std::string newLoc = (a_event->newLoc && a_event->newLoc->GetName())
        ? a_event->newLoc->GetName()
        : "unknown";
    EmitForWatchedActor(
        fid,
        entry,
        "location_changed",
        newLoc,
        -1.0f,
        "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESCombatEvent* a_event,
    RE::BSTEventSource<RE::TESCombatEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->actor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (a_event->newState.get() != RE::ACTOR_COMBAT_STATE::kCombat) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->actor->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "combat_started", 1500)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    EmitForWatchedActor(
        fid,
        entry,
        "combat_started",
        "TESCombatEvent::kCombat",
        -1.0f,
        "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESEnterBleedoutEvent* a_event,
    RE::BSTEventSource<RE::TESEnterBleedoutEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->actor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->actor->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "bleedout", 2000)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    EmitForWatchedActor(fid, entry, "bleedout", "TESEnterBleedoutEvent", -1.0f, "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESDeathEvent* a_event,
    RE::BSTEventSource<RE::TESDeathEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->actorDying) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->actorDying->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "died", 3000)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    EmitForWatchedActor(fid, entry, "died", "TESDeathEvent", -1.0f, "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESActivateEvent* a_event,
    RE::BSTEventSource<RE::TESActivateEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->objectActivated || !a_event->actionRef) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player || a_event->actionRef.get() != player) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->objectActivated->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "player_activated", 1500)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    EmitForWatchedActor(
        fid,
        entry,
        "player_activated",
        "Player activated watched NPC",
        ComputeActorDistanceMeters(fid, player->GetFormID()),
        "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESContainerChangedEvent* a_event,
    RE::BSTEventSource<RE::TESContainerChangedEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event) {
        return RE::BSEventNotifyControl::kContinue;
    }
    WatchEntry entry;
    RE::FormID matchedFid = 0;
    const char* dir = "changed";
    if (LookupWatch(a_event->newContainer, entry)) {
        matchedFid = a_event->newContainer;
        dir = "acquired";
    } else if (LookupWatch(a_event->oldContainer, entry)) {
        matchedFid = a_event->oldContainer;
        dir = "removed";
    } else {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(matchedFid, "item_changed", 300)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    std::string itemName = "item";
    if (auto* itemForm = RE::TESForm::LookupByID(a_event->baseObj)) {
        if (const char* n = itemForm->GetName(); n && n[0] != '\0') {
            itemName = n;
        }
    }
    EmitForWatchedActor(
        matchedFid,
        entry,
        "item_changed",
        std::string(dir) + ":" + itemName,
        -1.0f,
        "{\"role\":\"" + entry.role + "\",\"direction\":\"" + dir + "\",\"count\":" + std::to_string(a_event->itemCount) + "}");
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl NpcWatchManager::ProcessEvent(
    const RE::TESTopicInfoEvent* a_event,
    RE::BSTEventSource<RE::TESTopicInfoEvent>*)
{
    if (!hasWatchedActors_.load(std::memory_order_acquire) || !a_event || !a_event->speakerRef) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (a_event->type.get() != RE::TESTopicInfoEvent::TopicInfoEventType::kTopicBegin) {
        return RE::BSEventNotifyControl::kContinue;
    }
    const RE::FormID fid = a_event->speakerRef->GetFormID();
    WatchEntry entry;
    if (!LookupWatch(fid, entry)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (!ShouldEmitDebounced(fid, "vanilla_dialogue_started", 2000)) {
        return RE::BSEventNotifyControl::kContinue;
    }
    EmitForWatchedActor(
        fid,
        entry,
        "vanilla_dialogue_started",
        "topic_info=" + WitnessResolver::FormatFormId(a_event->topicInfoFormID),
        -1.0f,
        "{\"role\":\"" + entry.role + "\"}");
    return RE::BSEventNotifyControl::kContinue;
}
