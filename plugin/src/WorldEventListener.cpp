#include "WorldEventListener.h"
#include "SidecarClient.h"
#include "WitnessResolver.h"
#include "RE/C/Calendar.h"
#include "RE/S/ScriptEventSourceHolder.h"
#include "SKSE/Logger.h"

WorldEventListener* WorldEventListener::GetSingleton() {
    static WorldEventListener instance;
    return &instance;
}

double WorldEventListener::CurrentGameHours() {
    if (auto* cal = RE::Calendar::GetSingleton()) {
        return static_cast<double>(cal->GetHoursPassed());
    }
    return 0.0;
}

void WorldEventListener::RegisterAll() {
    auto* holder = RE::ScriptEventSourceHolder::GetSingleton();
    if (!holder) {
        SKSE::log::warn("WorldEventListener: ScriptEventSourceHolder unavailable");
        return;
    }
    holder->GetEventSource<RE::TESHitEvent>()->AddEventSink(this);
    holder->GetEventSource<RE::TESDeathEvent>()->AddEventSink(this);
    holder->GetEventSource<RE::TESCombatEvent>()->AddEventSink(this);
    holder->GetEventSource<RE::TESQuestStageEvent>()->AddEventSink(this);
    holder->GetEventSource<RE::TESContainerChangedEvent>()->AddEventSink(this);
    holder->GetEventSource<RE::TESCellFullyLoadedEvent>()->AddEventSink(this);
    SKSE::log::info("WorldEventListener: registered 6 Skyrim world event sinks");
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESHitEvent* event,
    RE::BSTEventSource<RE::TESHitEvent>*
) {
    if (!event || !event->target || !event->cause) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player || event->cause.get() != player) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* targetActor = event->target->As<RE::Actor>();
    if (!targetActor || targetActor == player) {
        return RE::BSEventNotifyControl::kContinue;
    }

    // 2-second anti-spam debounce per (player, target) pair
    const uint64_t key = static_cast<uint64_t>(targetActor->GetFormID());
    const auto now = std::chrono::steady_clock::now();
    {
        std::lock_guard<std::mutex> lock(debounceMutex_);
        auto it = lastHitTime_.find(key);
        if (it != lastHitTime_.end() &&
            std::chrono::duration_cast<std::chrono::seconds>(now - it->second).count() < 2) {
            return RE::BSEventNotifyControl::kContinue;
        }
        lastHitTime_[key] = now;
    }

    // Exclude targetActor so hitting an NPC alone in a room sends witnesses: [] (zero bystanders).
    auto witnesses = WitnessResolver::ResolveWitnesses(
        targetActor,
        25.0f,
        18.0f,
        WitnessChannel::SightOrHearing,
        targetActor->GetFormID()
    );
    auto loc = WitnessResolver::ResolveLocationId(targetActor);
    SidecarClient::GetSingleton()->SendCombatHit(
        "player",
        WitnessResolver::FormatFormId(targetActor->GetFormID()),
        loc,
        CurrentGameHours(),
        witnesses
    );
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESDeathEvent* event,
    RE::BSTEventSource<RE::TESDeathEvent>*
) {
    if (!event || !event->actorDying) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    auto* victim = event->actorDying->As<RE::Actor>();
    if (!victim) {
        return RE::BSEventNotifyControl::kContinue;
    }

    // Skyrim fires TESDeathEvent twice (dead=false dying, dead=true dead).
    // Deduplicate per victim within 5 seconds so we capture the death reliably once
    // (including player death before auto-reload and NPC-on-NPC kills per INV-4).
    const uint64_t key = static_cast<uint64_t>(victim->GetFormID());
    const auto now = std::chrono::steady_clock::now();
    {
        std::lock_guard<std::mutex> lock(debounceMutex_);
        auto it = lastDeathTime_.find(key);
        if (it != lastDeathTime_.end() &&
            std::chrono::duration_cast<std::chrono::seconds>(now - it->second).count() < 5) {
            return RE::BSEventNotifyControl::kContinue;
        }
        lastDeathTime_[key] = now;
    }

    std::string killerId = "unknown";
    if (event->actorKiller) {
        if (player && event->actorKiller.get() == player) {
            killerId = "player";
        } else {
            killerId = WitnessResolver::FormatFormId(event->actorKiller->GetFormID());
        }
    }

    auto loc = WitnessResolver::ResolveLocationId(victim);
    if (player && victim == player) {
        SidecarClient::GetSingleton()->SendPlayerDied(killerId, loc, CurrentGameHours());
        return RE::BSEventNotifyControl::kContinue;
    }

    auto witnesses = WitnessResolver::ResolveWitnesses(
        victim,
        30.0f,
        22.0f,
        WitnessChannel::SightOrHearing,
        victim->GetFormID()
    );
    const char* name = victim->GetName();
    SidecarClient::GetSingleton()->SendActorDeath(
        killerId,
        WitnessResolver::FormatFormId(victim->GetFormID()),
        (name && name[0] != '\0') ? name : "Unknown NPC",
        loc,
        CurrentGameHours(),
        witnesses
    );
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESCombatEvent* event,
    RE::BSTEventSource<RE::TESCombatEvent>*
) {
    if (!event || !event->actor || !event->targetActor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    if (event->newState != RE::ACTOR_COMBAT_STATE::kCombat) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player || (event->actor.get() != player && event->targetActor.get() != player)) {
        return RE::BSEventNotifyControl::kContinue;
    }

    auto* other = (event->actor.get() == player) ? event->targetActor.get() : event->actor.get();
    auto witnesses = WitnessResolver::ResolveWitnesses(
        player,
        25.0f,
        18.0f,
        WitnessChannel::SightOrHearing,
        other->GetFormID()
    );
    auto loc = WitnessResolver::ResolveLocationId(player);
    SidecarClient::GetSingleton()->SendCombatHit(
        "player",
        WitnessResolver::FormatFormId(other->GetFormID()),
        loc,
        CurrentGameHours(),
        witnesses
    );
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESQuestStageEvent* event,
    RE::BSTEventSource<RE::TESQuestStageEvent>*
) {
    if (!event || event->formID == 0) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player) {
        return RE::BSEventNotifyControl::kContinue;
    }

    std::string questId = WitnessResolver::FormatFormId(event->formID);
    std::string questName;
    std::string questType;
    bool isCompleted = false;
    if (auto* quest = RE::TESForm::LookupByID<RE::TESQuest>(event->formID)) {
        if (quest->GetName() && quest->GetName()[0] != '\0') {
            questName = quest->GetName();
        }
        isCompleted = quest->IsCompleted();
        switch (quest->GetType()) {
            case RE::QUEST_DATA::Type::kMainQuest: questType = "MainQuest"; break;
            case RE::QUEST_DATA::Type::kMagesGuild: questType = "MagesGuild"; break;
            case RE::QUEST_DATA::Type::kThievesGuild: questType = "ThievesGuild"; break;
            case RE::QUEST_DATA::Type::kDarkBrotherhood: questType = "DarkBrotherhood"; break;
            case RE::QUEST_DATA::Type::kCompanionsQuest: questType = "Companions"; break;
            case RE::QUEST_DATA::Type::kMiscellaneous: questType = "Miscellaneous"; break;
            case RE::QUEST_DATA::Type::kDaedric: questType = "Daedric"; break;
            case RE::QUEST_DATA::Type::kSideQuest: questType = "SideQuest"; break;
            case RE::QUEST_DATA::Type::kCivilWar: questType = "CivilWar"; break;
            case RE::QUEST_DATA::Type::kDLC01_Vampire: questType = "Dawnguard"; break;
            case RE::QUEST_DATA::Type::kDLC02_Dragonborn: questType = "Dragonborn"; break;
            default: questType = "Quest"; break;
        }
    }
    std::string label = questName.empty() ? questId : ("'" + questName + "' (" + questId + ")");
    std::string summary = isCompleted
        ? ("Completed " + (questType.empty() ? std::string("Quest") : questType) + " " + label + " at stage " + std::to_string(event->stage))
        : ("Quest " + label + " advanced to stage " + std::to_string(event->stage));
    auto witnesses = WitnessResolver::ResolveWitnesses(player, 40.0f, WitnessChannel::Sight);
    auto loc = WitnessResolver::ResolveLocationId(player);
    SidecarClient::GetSingleton()->SendQuestStageChanged(
        questId,
        event->stage,
        loc,
        CurrentGameHours(),
        summary,
        witnesses,
        questName,
        questType,
        isCompleted
    );
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESContainerChangedEvent* event,
    RE::BSTEventSource<RE::TESContainerChangedEvent>*
) {
    if (!event || event->itemCount <= 0) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player || event->newContainer != player->GetFormID() || event->oldContainer == 0) {
        return RE::BSEventNotifyControl::kContinue;
    }

    // Check if the source container is owned by another NPC/faction (potential theft)
    auto* oldRef = RE::TESForm::LookupByID<RE::TESObjectREFR>(event->oldContainer);
    if (!oldRef) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* owner = oldRef->GetOwner();
    if (!owner || owner == player->GetActorBase()) {
        return RE::BSEventNotifyControl::kContinue;
    }

    // INV-1: DetectionOnly witnesses — if nobody detected the player, witnesses is empty!
    auto witnesses = WitnessResolver::ResolveWitnesses(player, 15.0f, WitnessChannel::DetectionOnly);
    auto loc = WitnessResolver::ResolveLocationId(player);
    SidecarClient::GetSingleton()->SendCrimeDetected(
        "player",
        "theft",
        loc,
        CurrentGameHours(),
        witnesses,
        -25.0f
    );
    return RE::BSEventNotifyControl::kContinue;
}

RE::BSEventNotifyControl WorldEventListener::ProcessEvent(
    const RE::TESCellFullyLoadedEvent* event,
    RE::BSTEventSource<RE::TESCellFullyLoadedEvent>*
) {
    if (!event || !event->cell) {
        return RE::BSEventNotifyControl::kContinue;
    }
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player) {
        return RE::BSEventNotifyControl::kContinue;
    }

    auto loc = WitnessResolver::ResolveLocationId(player);
    {
        std::lock_guard<std::mutex> lock(debounceMutex_);
        if (loc == lastLocationId_) {
            return RE::BSEventNotifyControl::kContinue;
        }
        lastLocationId_ = loc;
    }

    SidecarClient::GetSingleton()->SendLocationEntered(loc, CurrentGameHours());
    return RE::BSEventNotifyControl::kContinue;
}
