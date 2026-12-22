#include "VanillaAiInterceptor.h"
#include "NpcWatchManager.h"
#include <MinHook.h>
#include <SKSE/SKSE.h>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <vector>

namespace {
    thread_local int g_bypassDepth = 0;

    void WriteInterceptorLog(const std::string& msg) {
        try {
            const char* home = std::getenv("USERPROFILE");
            if (!home) return;
            auto path = std::filesystem::path(home) / "Documents" / "My Games" /
                "Skyrim Special Edition" / "SKSE" / "SkyrimAIVoiceMod_debug.txt";
            std::ofstream file(path, std::ios::app);
            if (file.is_open()) {
                file << "VanillaAiInterceptor: " << msg << std::endl;
            }
        } catch (...) {
        }
    }

    std::string FormatFormIdHex(RE::FormID fid) {
        std::ostringstream oss;
        oss << "0x" << std::hex << std::uppercase << fid;
        return oss.str();
    }
}

VanillaAiInterceptor::ScopedBypass::ScopedBypass() {
    ++g_bypassDepth;
}

VanillaAiInterceptor::ScopedBypass::~ScopedBypass() {
    if (g_bypassDepth > 0) {
        --g_bypassDepth;
    }
}

bool VanillaAiInterceptor::IsBypassActive() {
    return g_bypassDepth > 0;
}

VanillaAiInterceptor* VanillaAiInterceptor::GetSingleton() {
    static VanillaAiInterceptor instance;
    return &instance;
}

bool VanillaAiInterceptor::InstallHooks() {
    if (hooksInstalled_.exchange(true)) {
        return true;
    }

    const MH_STATUS initStatus = MH_Initialize();
    if (initStatus != MH_OK && initStatus != MH_ERROR_ALREADY_INITIALIZED) {
        WriteInterceptorLog("ERROR: MH_Initialize failed status=" + std::to_string(static_cast<int>(initStatus)));
        hooksInstalled_.store(false);
        return false;
    }

    bool anyInstalled = false;

    // 1. Hook Actor::EvaluatePackage (SE: 36407, AE: 37401)
    {
        REL::Relocation<std::uintptr_t> target{ RELOCATION_ID(36407, 37401) };
        void* targetPtr = reinterpret_cast<void*>(target.address());
        const MH_STATUS cStatus = MH_CreateHook(
            targetPtr,
            reinterpret_cast<void*>(&HookedEvaluatePackage),
            reinterpret_cast<void**>(&origEvaluatePackage_));
        if (cStatus == MH_OK && MH_EnableHook(targetPtr) == MH_OK) {
            WriteInterceptorLog("Hooked Actor::EvaluatePackage @ " + FormatFormIdHex(static_cast<RE::FormID>(target.address() & 0xFFFFFFFF)));
            anyInstalled = true;
        } else {
            WriteInterceptorLog("WARN: Failed to hook Actor::EvaluatePackage status=" + std::to_string(static_cast<int>(cStatus)));
        }
    }

    // 2. Hook AIProcess::ApplyNewPackage (SE: 38247, AE: 39207)
    {
        REL::Relocation<std::uintptr_t> target{ RELOCATION_ID(38247, 39207) };
        void* targetPtr = reinterpret_cast<void*>(target.address());
        const MH_STATUS cStatus = MH_CreateHook(
            targetPtr,
            reinterpret_cast<void*>(&HookedApplyNewPackage),
            reinterpret_cast<void**>(&origApplyNewPackage_));
        if (cStatus == MH_OK && MH_EnableHook(targetPtr) == MH_OK) {
            WriteInterceptorLog("Hooked AIProcess::ApplyNewPackage @ " + FormatFormIdHex(static_cast<RE::FormID>(target.address() & 0xFFFFFFFF)));
            anyInstalled = true;
        } else {
            WriteInterceptorLog("WARN: Failed to hook AIProcess::ApplyNewPackage status=" + std::to_string(static_cast<int>(cStatus)));
        }
    }

    // 3. Hook AIProcess::SetCurrentPackage (SE: 38189, AE: 39149)
    // Blocks direct vanilla currentPackage writes (scenes, quest alias refreshes) on leased NPCs (journal#1064).
    {
        REL::Relocation<std::uintptr_t> target{ RELOCATION_ID(38189, 39149) };
        void* targetPtr = reinterpret_cast<void*>(target.address());
        const MH_STATUS cStatus = MH_CreateHook(
            targetPtr,
            reinterpret_cast<void*>(&HookedSetCurrentPackage),
            reinterpret_cast<void**>(&origSetCurrentPackage_));
        if (cStatus == MH_OK && MH_EnableHook(targetPtr) == MH_OK) {
            WriteInterceptorLog("Hooked AIProcess::SetCurrentPackage @ " + FormatFormIdHex(static_cast<RE::FormID>(target.address() & 0xFFFFFFFF)));
            anyInstalled = true;
        } else {
            WriteInterceptorLog("WARN: Failed to hook AIProcess::SetCurrentPackage status=" + std::to_string(static_cast<int>(cStatus)));
        }
    }

    // 4. Hook AIProcess::StartInterruptPackage (SE: 39029, AE: 40096)
    // Blocks unsolicited vanilla interrupt packages (spectator, greet, trespass) on leased NPCs (journal#1064).
    {
        REL::Relocation<std::uintptr_t> target{ RELOCATION_ID(39029, 40096) };
        void* targetPtr = reinterpret_cast<void*>(target.address());
        const MH_STATUS cStatus = MH_CreateHook(
            targetPtr,
            reinterpret_cast<void*>(&HookedStartInterruptPackage),
            reinterpret_cast<void**>(&origStartInterruptPackage_));
        if (cStatus == MH_OK && MH_EnableHook(targetPtr) == MH_OK) {
            WriteInterceptorLog("Hooked AIProcess::StartInterruptPackage @ " + FormatFormIdHex(static_cast<RE::FormID>(target.address() & 0xFFFFFFFF)));
            anyInstalled = true;
        } else {
            WriteInterceptorLog("WARN: Failed to hook AIProcess::StartInterruptPackage status=" + std::to_string(static_cast<int>(cStatus)));
        }
    }

    // 5. VTable Hook Character::PutCreatedPackage (SE/AE slot 0x0DF)
    {
        REL::Relocation<std::uintptr_t> vtbl{ RE::VTABLE_Character[0] };
        origPutCreatedPackage_ = vtbl.write_vfunc(0x0DF, HookedPutCreatedPackage);
        WriteInterceptorLog("Hooked Character::PutCreatedPackage vfunc 0x0DF");
        anyInstalled = true;
    }

    return anyInstalled;
}

void VanillaAiInterceptor::AcquireLease(RE::FormID actorFormId, uint32_t ttlSeconds, const std::string& reason) {
    if (actorFormId == 0 || actorFormId == 0x14) {
        return; // Never lease the player
    }
    const uint32_t clampedTtl = (ttlSeconds < 5) ? 5 : ((ttlSeconds > 300) ? 300 : ttlSeconds);
    const auto now = std::chrono::steady_clock::now();
    const auto expiry = now + std::chrono::seconds(clampedTtl);
    bool isNew = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        auto it = leases_.find(actorFormId);
        if (it == leases_.end()) {
            isNew = true;
            leases_.emplace(actorFormId, LeaseEntry{ expiry, reason, {} });
        } else {
            if (expiry > it->second.expiresAt) {
                it->second.expiresAt = expiry;
            }
            if (!reason.empty()) {
                it->second.reason = reason;
            }
        }
        hasAnyLeases_.store(!leases_.empty(), std::memory_order_release);
    }
    if (isNew) {
        WriteInterceptorLog("Acquired AI lease for " + FormatFormIdHex(actorFormId) +
            " ttl=" + std::to_string(clampedTtl) + "s reason=" + reason);
    }
}

void VanillaAiInterceptor::ReleaseLease(RE::FormID actorFormId, bool restoreVanillaAi) {
    if (actorFormId == 0) return;
    bool removed = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        removed = leases_.erase(actorFormId) > 0;
        hasAnyLeases_.store(!leases_.empty(), std::memory_order_release);
    }
    if (!removed) return;

    WriteInterceptorLog("Released AI lease for " + FormatFormIdHex(actorFormId) +
        " restoreVanilla=" + (restoreVanillaAi ? "true" : "false"));

    if (restoreVanillaAi) {
        if (auto* ti = SKSE::GetTaskInterface()) {
            ti->AddTask([actorFormId]() {
                if (auto* actor = RE::TESForm::LookupByID<RE::Actor>(actorFormId); actor && !actor->IsDead()) {
                    ScopedBypass bypass;
                    actor->EndInterruptPackage(true);
                    if (!actor->IsInCombat()) {
                        actor->EvaluatePackage(false, false);
                    }
                }
            });
        }
    }
}

void VanillaAiInterceptor::ReleaseAllLeases(bool restoreVanillaAi) {
    std::vector<RE::FormID> released;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        released.reserve(leases_.size());
        for (const auto& [fid, _] : leases_) {
            released.push_back(fid);
        }
        leases_.clear();
        hasAnyLeases_.store(false, std::memory_order_release);
    }
    if (released.empty()) return;

    WriteInterceptorLog("Released ALL AI leases (count=" + std::to_string(released.size()) + ")");
    if (restoreVanillaAi) {
        if (auto* ti = SKSE::GetTaskInterface()) {
            ti->AddTask([released = std::move(released)]() {
                ScopedBypass bypass;
                for (RE::FormID fid : released) {
                    if (auto* actor = RE::TESForm::LookupByID<RE::Actor>(fid); actor && !actor->IsDead()) {
                        actor->EndInterruptPackage(true);
                        if (!actor->IsInCombat()) {
                            actor->EvaluatePackage(false, false);
                        }
                    }
                }
            });
        }
    }
}

bool VanillaAiInterceptor::IsLeased(RE::FormID actorFormId) {
    if (!hasAnyLeases_.load(std::memory_order_acquire) || actorFormId == 0) {
        return false;
    }
    const auto now = std::chrono::steady_clock::now();
    std::lock_guard<std::mutex> lock(mutex_);
    auto it = leases_.find(actorFormId);
    if (it == leases_.end()) {
        return false;
    }
    if (now >= it->second.expiresAt) {
        leases_.erase(it);
        hasAnyLeases_.store(!leases_.empty(), std::memory_order_release);
        return false;
    }
    return true;
}

bool VanillaAiInterceptor::CheckAndMaybeLogIntercept(RE::Actor* actor, const char* hookName) {
    if (!actor || actor->IsPlayerRef() || IsBypassActive()) {
        return false;
    }
    if (!hasAnyLeases_.load(std::memory_order_acquire)) {
        return false;
    }

    const RE::FormID fid = actor->GetFormID();
    const auto now = std::chrono::steady_clock::now();

    std::string reason;
    bool shouldLog = false;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        auto it = leases_.find(fid);
        if (it == leases_.end()) {
            return false;
        }
        if (now >= it->second.expiresAt) {
            leases_.erase(it);
            hasAnyLeases_.store(!leases_.empty(), std::memory_order_release);
            return false;
        }
        // Combat or death IMMEDIATELY releases the lease so vanilla survival/combat AI wins!
        if (actor->IsDead() || actor->IsInCombat()) {
            leases_.erase(it);
            hasAnyLeases_.store(!leases_.empty(), std::memory_order_release);
            WriteInterceptorLog("Auto-released lease on combat/death for " + FormatFormIdHex(fid));
            return false;
        }
        reason = it->second.reason;
        if (now - it->second.lastLogAt >= std::chrono::seconds(3)) {
            it->second.lastLogAt = now;
            shouldLog = true;
        }
    }

    const uint64_t total = interceptedCount_.fetch_add(1, std::memory_order_relaxed) + 1;
    NpcWatchManager::GetSingleton()->NotifyPackageIntercepted(fid, hookName);
    if (shouldLog) {
        const char* rawName = actor->GetName();
        std::string npcName = (rawName && rawName[0] != '\0') ? rawName : FormatFormIdHex(fid);
        WriteInterceptorLog("BLOCKED " + std::string(hookName) + " for " + npcName +
            " (" + FormatFormIdHex(fid) + ", lease=" + reason +
            ", total_blocked=" + std::to_string(total) + ")");
    }
    return true;
}

void VanillaAiInterceptor::HookedEvaluatePackage(RE::Actor* a_this, bool a_immediate, bool a_resetAI) {
    if (GetSingleton()->CheckAndMaybeLogIntercept(a_this, "Actor::EvaluatePackage")) {
        return;
    }
    if (origEvaluatePackage_) {
        origEvaluatePackage_(a_this, a_immediate, a_resetAI);
    }
}

bool VanillaAiInterceptor::HookedApplyNewPackage(RE::AIProcess* a_this, RE::Character* a_actor) {
    // Verified via SkyrimSE.exe 1.7.104.0 disassembly (journal#1064):
    // AIProcess::ApplyNewPackage calls Actor::PickBestPackage() and overwrites `currentPackage`
    // (NOT `runOncePackage`), then resets movement/furniture state. Our own packages (`kDoNothing`,
    // `kGetUpFromChairBed`) write `runOncePackage` via PutCreatedPackage/SetRunOncePackage, and
    // PathToReference submits directly to MovementControllerNPC. Therefore, for any leased NPC
    // (when !IsBypassActive()), ApplyNewPackage MUST ALWAYS be blocked!
    if (a_this && a_actor && GetSingleton()->CheckAndMaybeLogIntercept(a_actor, "AIProcess::ApplyNewPackage")) {
        return false;
    }
    return origApplyNewPackage_ ? origApplyNewPackage_(a_this, a_actor) : false;
}

void VanillaAiInterceptor::HookedSetCurrentPackage(RE::AIProcess* a_this, RE::TESPackage* a_package, RE::Actor* a_actor) {
    if (a_this && a_actor && GetSingleton()->CheckAndMaybeLogIntercept(a_actor, "AIProcess::SetCurrentPackage")) {
        return;
    }
    if (origSetCurrentPackage_) {
        origSetCurrentPackage_(a_this, a_package, a_actor);
    }
}

void VanillaAiInterceptor::HookedStartInterruptPackage(
    RE::AIProcess* a_this,
    RE::Actor* a_actor,
    RE::TESPackage* a_package,
    RE::TESObjectREFR* a_target) {
    if (a_this && a_actor && !a_actor->IsPlayerRef() && !IsBypassActive()) {
        bool isPluginAllowed = false;
        if (a_package) {
            const auto ptype = a_package->packData.packType.get();
            isPluginAllowed =
                ptype == RE::PACKAGE_TYPE::kDoNothing ||
                ptype == RE::PACKAGE_TYPE::kGetUpFromChairBed ||
                ptype == RE::PACKAGE_TYPE::kTravel;
        }
        if (!isPluginAllowed && GetSingleton()->CheckAndMaybeLogIntercept(a_actor, "AIProcess::StartInterruptPackage")) {
            return;
        }
    }
    if (origStartInterruptPackage_) {
        origStartInterruptPackage_(a_this, a_actor, a_package, a_target);
    }
}

void VanillaAiInterceptor::HookedPutCreatedPackage(
    RE::Actor* a_this,
    RE::TESPackage* a_package,
    bool a_tempPackage,
    bool a_createdPackage,
    bool a_allowFromFurniture) {
    // Allow our own dynamic/created movement & stance packages (PathToReference, DoNothing, GetUp)
    // while blocking unsolicited vanilla non-created interrupt packages (Trespass, Spectator, AvoidPlayer, Sandbox, UseItemAt).
    bool allowPackage = true;
    bool isAllowedForLeased = false;
    if (a_this && !a_this->IsPlayerRef() && !IsBypassActive() && a_package) {
        if (GetSingleton()->IsLeased(a_this->GetFormID())) {
            if (!a_this->IsDead() && !a_this->IsInCombat()) {
                const auto ptype = a_package->packData.packType.get();
                const bool isPluginAllowedType =
                    ptype == RE::PACKAGE_TYPE::kDoNothing ||
                    ptype == RE::PACKAGE_TYPE::kGetUpFromChairBed ||
                    ptype == RE::PACKAGE_TYPE::kTravel ||
                    ptype == RE::PACKAGE_TYPE::kMovementBlocked;
                const bool isDynamicCreated = a_createdPackage || a_package->IsDynamicForm();
                if (!isPluginAllowedType && !isDynamicCreated) {
                    allowPackage = false;
                    GetSingleton()->CheckAndMaybeLogIntercept(a_this, "Character::PutCreatedPackage");
                } else {
                    isAllowedForLeased = true;
                }
            }
        }
    }
    if (allowPackage && origPutCreatedPackage_.address() != 0) {
        if (isAllowedForLeased) {
            // Let PathToReference / DoNothing / GetUp finish applying internally without being blocked
            // by our own EvaluatePackage / ApplyNewPackage hooks!
            ScopedBypass bypass;
            origPutCreatedPackage_(a_this, a_package, a_tempPackage, a_createdPackage, a_allowFromFurniture);
        } else {
            origPutCreatedPackage_(a_this, a_package, a_tempPackage, a_createdPackage, a_allowFromFurniture);
        }
    }
}
