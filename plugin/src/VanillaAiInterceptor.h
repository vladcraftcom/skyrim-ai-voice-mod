#pragma once

#include <RE/Skyrim.h>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <mutex>
#include <string>
#include <unordered_map>

/// Native SKSE Creation Engine AI Package Interceptor & NPC Lease Manager (journal#1050).
///
/// While an NPC is owned ("leased") by our AI Action Graph / Approach / Speech layer,
/// intercepts vanilla Creation Engine AI package re-evaluations (`Actor::EvaluatePackage`,
/// `AIProcess::ApplyNewPackage`, and non-created vanilla `Character::PutCreatedPackage` interrupts)
/// so Skyrim's built-in sandbox / alchemy-table / schedule packages cannot hijack the NPC mid-action.
///
/// Safety guarantees:
/// - Zero-overhead atomic fast path when no NPC is leased.
/// - Automatic instant release if the NPC enters combat or dies.
/// - Safety TTL per lease (default 60s, renewed on every step) so no NPC can ever be stuck.
/// - Full release + `EvaluatePackage` restoration on Action Graph completion, WS disconnect, or revert.
class VanillaAiInterceptor {
public:
    static VanillaAiInterceptor* GetSingleton();

    /// Installs MinHook detours on `Actor::EvaluatePackage` and `AIProcess::ApplyNewPackage`,
    /// plus vtable hook on `RE::Character::PutCreatedPackage`. Idempotent.
    bool InstallHooks();

    /// Acquires or refreshes an exclusive AI lease on `actorFormId` for `ttlSeconds`.
    void AcquireLease(RE::FormID actorFormId, uint32_t ttlSeconds = 60, const std::string& reason = "action_graph");

    /// Releases the AI lease on `actorFormId` and optionally triggers vanilla `EvaluatePackage`
    /// on Skyrim's main thread so the NPC smoothly resumes their normal schedule.
    void ReleaseLease(RE::FormID actorFormId, bool restoreVanillaAi = true);

    /// Releases all active leases (e.g., on sidecar WebSocket disconnect or game revert).
    void ReleaseAllLeases(bool restoreVanillaAi = true);

    /// Returns true if `actorFormId` currently holds an unexpired AI lease.
    bool IsLeased(RE::FormID actorFormId);

    /// Returns true if any NPC currently holds an AI lease.
    bool HasAnyActiveLeases() const { return hasAnyLeases_.load(std::memory_order_acquire); }

    /// Returns the total number of vanilla AI package evaluations intercepted since plugin load.
    uint64_t InterceptedCount() const { return interceptedCount_.load(std::memory_order_relaxed); }

    /// RAII thread-local guard allowing our own plugin's intentional calls to `EvaluatePackage`,
    /// `InitiateDoNothingPackage`, `InitiateGetUpPackage`, or `EndInterruptPackage` to pass through.
    class ScopedBypass {
    public:
        ScopedBypass();
        ~ScopedBypass();
        ScopedBypass(const ScopedBypass&) = delete;
        ScopedBypass& operator=(const ScopedBypass&) = delete;
    };

    static bool IsBypassActive();

private:
    VanillaAiInterceptor() = default;

    struct LeaseEntry {
        std::chrono::steady_clock::time_point expiresAt;
        std::string reason;
        std::chrono::steady_clock::time_point lastLogAt{};
    };

    bool CheckAndMaybeLogIntercept(RE::Actor* actor, const char* hookName);

    // Hooked Creation Engine functions (verified against SkyrimSE.exe 1.7.104.0, journal#1064)
    using EvaluatePackage_t = void (*)(RE::Actor* a_this, bool a_immediate, bool a_resetAI);
    using ApplyNewPackage_t = bool (*)(RE::AIProcess* a_this, RE::Character* a_actor);
    using SetCurrentPackage_t = void (*)(RE::AIProcess* a_this, RE::TESPackage* a_package, RE::Actor* a_actor);
    using StartInterruptPackage_t = void (*)(RE::AIProcess* a_this, RE::Actor* a_actor, RE::TESPackage* a_package, RE::TESObjectREFR* a_target);
    using PutCreatedPackage_t = void (*)(RE::Actor* a_this, RE::TESPackage* a_package, bool a_tempPackage, bool a_createdPackage, bool a_allowFromFurniture);

    static void HookedEvaluatePackage(RE::Actor* a_this, bool a_immediate, bool a_resetAI);
    static bool HookedApplyNewPackage(RE::AIProcess* a_this, RE::Character* a_actor);
    static void HookedSetCurrentPackage(RE::AIProcess* a_this, RE::TESPackage* a_package, RE::Actor* a_actor);
    static void HookedStartInterruptPackage(RE::AIProcess* a_this, RE::Actor* a_actor, RE::TESPackage* a_package, RE::TESObjectREFR* a_target);
    static void HookedPutCreatedPackage(RE::Actor* a_this, RE::TESPackage* a_package, bool a_tempPackage, bool a_createdPackage, bool a_allowFromFurniture);

    static inline EvaluatePackage_t origEvaluatePackage_ = nullptr;
    static inline ApplyNewPackage_t origApplyNewPackage_ = nullptr;
    static inline SetCurrentPackage_t origSetCurrentPackage_ = nullptr;
    static inline StartInterruptPackage_t origStartInterruptPackage_ = nullptr;
    static inline REL::Relocation<PutCreatedPackage_t> origPutCreatedPackage_;

    std::atomic<bool> hooksInstalled_{ false };
    std::atomic<bool> hasAnyLeases_{ false };
    std::atomic<uint64_t> interceptedCount_{ 0 };

    mutable std::mutex mutex_;
    std::unordered_map<RE::FormID, LeaseEntry> leases_;
};
