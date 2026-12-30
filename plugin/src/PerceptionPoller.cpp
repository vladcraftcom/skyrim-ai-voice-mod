#include "PerceptionPoller.h"
#include "SidecarClient.h"
#include "WitnessResolver.h"
#include "RE/Skyrim.h"
#include "RE/C/Calendar.h"
#include "RE/P/ProcessLists.h"
#include "SKSE/API.h"
#include <algorithm>
#include <cmath>
#include <iomanip>
#include <sstream>
#include <vector>

namespace {
    std::string EscapeJsonStr(const std::string& input) {
        std::string out;
        out.reserve(input.size() + 8);
        for (char c : input) {
            switch (c) {
                case '\"': out += "\\\""; break;
                case '\\': out += "\\\\"; break;
                case '\n': out += "\\n"; break;
                case '\r': out += "\\r"; break;
                case '\t': out += "\\t"; break;
                default:
                    if (static_cast<unsigned char>(c) >= 0x20) {
                        out += c;
                    }
                    break;
            }
        }
        return out;
    }

    struct ActorCandidate {
        RE::Actor* actor = nullptr;
        float distMeters = 0.0f;
        bool isDead = false;
    };
}

PerceptionPoller* PerceptionPoller::GetSingleton() {
    static PerceptionPoller instance;
    return &instance;
}

void PerceptionPoller::Start(uint32_t intervalMs) {
    if (running_.exchange(true)) {
        return;
    }
    intervalMs_ = intervalMs < 500 ? 500 : intervalMs;
    worker_ = std::thread([this]() {
        while (running_.load()) {
            std::this_thread::sleep_for(std::chrono::milliseconds(intervalMs_));
            if (!running_.load()) {
                break;
            }
            if (taskInFlight_.exchange(true)) {
                continue;
            }
            if (auto* taskIfc = SKSE::GetTaskInterface()) {
                taskIfc->AddTask([]() {
                    PerceptionPoller::GetSingleton()->PollOnMainThread();
                });
            } else {
                taskInFlight_.store(false);
            }
        }
    });
}

void PerceptionPoller::Stop() {
    if (!running_.exchange(false)) {
        return;
    }
    if (worker_.joinable()) {
        worker_.join();
    }
}

void PerceptionPoller::PollOnMainThread() {
    struct ScopeReset {
        std::atomic<bool>& flag;
        ~ScopeReset() { flag.store(false); }
    } resetGuard{ taskInFlight_ };

    auto* ui = RE::UI::GetSingleton();
    if (!ui || ui->GameIsPaused()) {
        return;
    }

    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player || player->IsDead()) {
        return;
    }

    auto* playerCell = player->GetParentCell();
    if (!playerCell) {
        return;
    }

    auto* processLists = RE::ProcessLists::GetSingleton();
    if (!processLists) {
        return;
    }

    const bool isInterior = playerCell->IsInteriorCell();
    const auto playerPos = player->GetPosition();
    const std::string locationId = WitnessResolver::ResolveLocationId(player);
    const bool playerSneaking = player->IsSneaking();
    const bool playerInCombat = player->IsInCombat();
    bool playerWeaponDrawn = false;
    if (auto* pState = player->AsActorState()) {
        playerWeaponDrawn = pState->IsWeaponDrawn();
    }

    double gameHours = 0.0;
    if (auto* cal = RE::Calendar::GetSingleton()) {
        gameHours = static_cast<double>(cal->GetHoursPassed());
    }

    // M32-2 (journal#625, journal#626): Immediately notify sidecar when in-game calendar crosses
    // a 24h day boundary (or advances >= 1.0 in-game hour) so Daily Rumor Cron ticks promptly
    // even under high timescale (`set timescale to N`) or when no NPCs are nearby.
    if (gameHours > 0.0) {
        static std::int64_t s_lastSentGameDay = -1;
        static double s_lastSentGameHours = -1.0;
        const std::int64_t curDay = static_cast<std::int64_t>(std::floor(gameHours / 24.0));
        if (s_lastSentGameDay < 0 || curDay < s_lastSentGameDay) {
            // First poll or reloaded an earlier save.
            s_lastSentGameDay = curDay;
            s_lastSentGameHours = gameHours;
        } else if (curDay > s_lastSentGameDay || (gameHours - s_lastSentGameHours) >= 1.0) {
            s_lastSentGameDay = curDay;
            s_lastSentGameHours = gameHours;
            SidecarClient::GetSingleton()->SendGameTimeAdvanced(gameHours);
        }
    }

    // Authentic WICourier ForceGreet arrival watchdog:
    // After WICourier (0x00039FB7) spawns out-of-sight and sprints up to ForceGreet range (<= 4.6m)
    // via vanilla PACK 0x00039FC0 with pending letters (WICourierItemCount >= 1), if vanilla
    // ForceGreet hasn't opened DialogueMenu after ~1.5s, invoke native SetDialogueWithPlayer with
    // vanilla INFO 0x00039F79 ("I've been looking for you...") so TIF__00039F81 hands over the letter.
    {
        static int s_courierWaitingTicks = 0;
        static int s_courierCooldownTicks = 0;
        if (s_courierCooldownTicks > 0) {
            --s_courierCooldownTicks;
        } else if (!playerInCombat &&
                   !ui->IsMenuOpen(RE::DialogueMenu::MENU_NAME) &&
                   !ui->IsMenuOpen(RE::BookMenu::MENU_NAME)) {
            auto* courierItemCount = RE::TESForm::LookupByID<RE::TESGlobal>(0x00039FBB);
            auto* courierActor = RE::TESForm::LookupByID<RE::Actor>(0x00039FB7);
            if (courierItemCount && courierItemCount->value >= 1.0f &&
                courierActor && !courierActor->IsDisabled() && !courierActor->IsDead() &&
                courierActor->GetParentCell() == playerCell) {
                const float distM = courierActor->GetPosition().GetDistance(playerPos) / WitnessResolver::kUnitsPerMeter;
                if (distM <= 4.6f) {
                    ++s_courierWaitingTicks;
                    if (s_courierWaitingTicks >= 6) {
                        auto* topic = RE::TESForm::LookupByID<RE::TESTopic>(0x00039F70);
                        RE::TESTopicInfo* topicInfo = nullptr;
                        if (topic && topic->topicInfos && topic->numTopicInfos > 0) {
                            for (std::uint32_t i = 0; i < topic->numTopicInfos; ++i) {
                                if (topic->topicInfos[i] && topic->topicInfos[i]->GetFormID() == 0x00039F79) {
                                    topicInfo = topic->topicInfos[i];
                                    break;
                                }
                            }
                            if (!topicInfo) {
                                topicInfo = topic->topicInfos[0];
                            }
                        }
                        const bool dlgRet = courierActor->SetDialogueWithPlayer(true, true, topicInfo);
                        SKSE::log::info("WICourier arrival fallback: dist={:.1f}m nInfos={} SetDlg={}",
                            distM, topic ? topic->numTopicInfos : 0, dlgRet);
                        s_courierWaitingTicks = 0;
                        s_courierCooldownTicks = 10;
                    }
                } else {
                    s_courierWaitingTicks = 0;
                }
            } else {
                s_courierWaitingTicks = 0;
            }
        }
    }

    // 3-tier scope-based NPC visibility (journal#1057):
    // 1. Interior cell (e.g. Dragonsreach): entire interior cell (no distance cap, strictly same cell).
    // 2. Exterior inside a city/settlement: full city/hold scope (150m).
    // 3. Exterior wilderness outside any city: 20m radius.
    const bool isCityExterior = !isInterior && !locationId.empty()
        && locationId != "skyrim" && locationId != "wilderness";
    const float effectiveMaxScanMeters = isInterior ? 1000.0f : (isCityExterior ? 150.0f : 20.0f);
    constexpr float kSightMeters = 30.0f;
    constexpr float kHearClearMeters = 18.0f;
    constexpr float kHearWallMeters = kHearClearMeters * WitnessResolver::kWallHearingAttenuation;
    constexpr float kCorpseSightMeters = 15.0f;
    const size_t kMaxLivingNpcs = (isInterior || isCityExterior) ? 32 : 16;

    std::vector<ActorCandidate> living;
    std::vector<ActorCandidate> corpses;

    for (auto& handle : processLists->highActorHandles) {
        auto actorPtr = handle.get();
        auto* actor = actorPtr.get();
        if (!actor || actor == player || actor->IsDisabled() || actor->IsDeleted() || !actor->Get3D()) {
            continue;
        }
        // Skip broken/invisible dynamically spawned 0x000173C2 template ghosts
        if (actor->IsDynamicForm()) {
            auto* baseNpc = actor->GetActorBase();
            if (baseNpc && (baseNpc->GetFormID() == 0x000173C2 || !baseNpc->defaultOutfit)) {
                continue;
            }
        }
        if (isInterior && actor->GetParentCell() != playerCell) {
            continue;
        }

        const auto pos = actor->GetPosition();
        const float dx = pos.x - playerPos.x;
        const float dy = pos.y - playerPos.y;
        const float dz = pos.z - playerPos.z;
        const float distMeters = std::sqrt(dx * dx + dy * dy + dz * dz) / WitnessResolver::kUnitsPerMeter;
        if (distMeters > effectiveMaxScanMeters) {
            continue;
        }

        if (actor->IsDead()) {
            if (distMeters <= kCorpseSightMeters) {
                corpses.push_back({ actor, distMeters, true });
            }
        } else if (actor->HasKeywordString("ActorTypeNPC")) {
            living.push_back({ actor, distMeters, false });
        }
    }

    if (living.empty()) {
        return;
    }

    std::sort(living.begin(), living.end(), [](const ActorCandidate& a, const ActorCandidate& b) {
        return a.distMeters < b.distMeters;
    });
    if (living.size() > kMaxLivingNpcs) {
        living.resize(kMaxLivingNpcs);
    }

    // M54-3 & M60 (journal#934, #1057): Scope-based loose item visibility:
    // - Interior cell (`isInterior == true`): scan the ENTIRE interior cell (`playerCell->ForEachReference`)
    //   so every NPC inside the room/hall sees the RefIDs of all loose pickupable items in the cell.
    // - Exterior (`isInterior == false`): scan within 35m of player so each nearby NPC receives
    //   all loose items within 15.0m of that NPC.
    struct GroundItemCandidate {
        std::string refId;
        std::string name;
        std::string kind;
        RE::NiPoint3 pos;
        bool isDynamicSpawn;
    };
    std::vector<GroundItemCandidate> groundItems;
    auto collectItemRef = [&](RE::TESObjectREFR* ref) -> RE::BSContainer::ForEachResult {
        if (!ref || ref->IsDisabled() || ref->IsDeleted()) {
            return RE::BSContainer::ForEachResult::kContinue;
        }
        if (isInterior && ref->GetParentCell() != playerCell) {
            return RE::BSContainer::ForEachResult::kContinue;
        }
        auto* base = ref->GetBaseObject();
        if (!base) {
            return RE::BSContainer::ForEachResult::kContinue;
        }
        const char* kindStr = nullptr;
        switch (base->GetFormType()) {
            case RE::FormType::Weapon: kindStr = "weapon"; break;
            case RE::FormType::Armor: kindStr = "armor"; break;
            case RE::FormType::Misc: kindStr = "misc"; break;
            case RE::FormType::AlchemyItem: kindStr = "potion"; break;
            case RE::FormType::Book: kindStr = "book"; break;
            case RE::FormType::KeyMaster: kindStr = "key"; break;
            case RE::FormType::Ingredient: kindStr = "ingredient"; break;
            case RE::FormType::Ammo: kindStr = "ammo"; break;
            case RE::FormType::SoulGem: kindStr = "soulgem"; break;
            default: break;
        }
        if (!kindStr) {
            return RE::BSContainer::ForEachResult::kContinue;
        }
        const char* itemNameRaw = ref->GetName();
        if (!itemNameRaw || itemNameRaw[0] == '\0') {
            return RE::BSContainer::ForEachResult::kContinue;
        }
        const RE::FormID fid = ref->GetFormID();
        groundItems.push_back({
            WitnessResolver::FormatFormId(fid),
            std::string(itemNameRaw),
            std::string(kindStr),
            ref->GetPosition(),
            (fid & 0xFF000000u) == 0xFF000000u
        });
        if (groundItems.size() >= 256) {
            return RE::BSContainer::ForEachResult::kStop;
        }
        return RE::BSContainer::ForEachResult::kContinue;
    };
    if (isInterior) {
        playerCell->ForEachReference(collectItemRef);
    } else if (auto* tes = RE::TES::GetSingleton()) {
        constexpr float kExteriorItemScanRadiusUnits = 35.0f * WitnessResolver::kUnitsPerMeter;
        tes->ForEachReferenceInRange(player, kExteriorItemScanRadiusUnits, collectItemRef);
    }

    std::ostringstream sig;
    sig << locationId << "|" << (isInterior ? 1 : 0) << "|"
        << (playerSneaking ? 1 : 0) << (playerWeaponDrawn ? 1 : 0) << (playerInCombat ? 1 : 0) << "|";

    std::ostringstream arr;
    arr << std::fixed << std::setprecision(1) << "[";

    // M68-3 (journal#1178, #1179, #1180): Collect live active factions (automatically reflecting
    // runtime Civil War / guild mutations) + BGSRelationship authority links per living NPC.
    std::ostringstream authArr;
    authArr << "[";
    bool firstAuth = true;

    auto mapKnownAuthorityFactionEdid = [](RE::TESFaction* f) -> std::string {
        if (!f) return "";
        switch (f->GetFormID()) {
            case 0x0003662A: return "GovRuling";
            case 0x00036629: return "GovExiled";
            case 0x00050920: return "JobJarlFaction";
            case 0x00050922: return "JobStewardFaction";
            case 0x0005091F: return "JobHousecarlFaction";
            case 0x0005091E: return "JobCourtWizardFaction";
            case 0x00086EEE: return "IsGuardFaction";
            case 0x00051596: return "JobMerchantFaction";
            case 0x0005091D: return "JobBlacksmithFaction";
            case 0x000C2473: return "WhiterunDragonsreachServants";
            case 0x00065794: return "DragonsreachOccupants";
            default: break;
        }
        const char* rawEdid = f->GetFormEditorID();
        if (rawEdid && rawEdid[0] != '\0') return std::string(rawEdid);
        if (f->TracksCrimes()) {
            return "CrimeFaction_" + WitnessResolver::FormatFormId(f->GetFormID());
        }
        if (f->IsVendor()) {
            return "Services_" + WitnessResolver::FormatFormId(f->GetFormID());
        }
        return "";
    };

    auto mapAuthorityAssocKind = [](RE::FormID assocFid) -> const char* {
        switch (assocFid) {
            case 0x0001E817: return "boss_employee";
            case 0x0001E75A: return "jarl_steward";
            case 0x0001E75D: return "jarl_housecarl";
            case 0x0001E74F: return "master_assistant";
            default: return nullptr;
        }
    };

    bool firstObs = true;
    for (const auto& cand : living) {
        RE::Actor* npc = cand.actor;
        const std::string npcId = WitnessResolver::FormatFormId(npc->GetFormID());
        const char* rawName = npc->GetName();
        const std::string npcName = (rawName && rawName[0] != '\0') ? std::string(rawName) : npcId;

        bool losArg2 = false;
        const bool hasLosToPlayer = (cand.distMeters <= kSightMeters) && npc->HasLineOfSight(player, losArg2);
        const int detectionLevel = npc->RequestDetectionLevel(player);
        // M12B-2: Detection-aware sight (preserves INV-1 wall occlusion while allowing all nearby
        // civilians/guards who detect the player to see weapon draws and stealth crouching).
        const bool canSeePlayer = playerSneaking
            ? ((detectionLevel > 0) && (hasLosToPlayer || cand.distMeters <= 15.0f))
            : (hasLosToPlayer || (detectionLevel > 0 && cand.distMeters <= kSightMeters));
        const bool canHearPlayer = canSeePlayer
            ? (cand.distMeters <= kHearClearMeters)
            : ((cand.distMeters <= kHearWallMeters && detectionLevel > 0)
                || (playerInCombat && cand.distMeters <= 25.0f * WitnessResolver::kWallHearingAttenuation));

        const bool npcInCombat = npc->IsInCombat();
        bool npcWeaponDrawn = false;
        if (auto* aState = npc->AsActorState()) {
            npcWeaponDrawn = aState->IsWeaponDrawn();
        }

        // Collect visible corpses & nearby living NPCs from this NPC's own line of sight.
        std::vector<std::string> visibleCorpseIds;
        std::vector<std::pair<std::string, std::pair<std::string, float>>> visibleCorpses;
        for (const auto& c : corpses) {
            bool cLosArg = false;
            if (npc->HasLineOfSight(c.actor, cLosArg)) {
                std::string cid = WitnessResolver::FormatFormId(c.actor->GetFormID());
                const char* cNameRaw = c.actor->GetName();
                std::string cName = (cNameRaw && cNameRaw[0] != '\0') ? std::string(cNameRaw) : cid;
                visibleCorpseIds.push_back(cid);
                visibleCorpses.push_back({ cid, { cName, c.distMeters } });
            }
        }

        // Collect loose ground items for this NPC:
        // - Interior cell: ALL loose items in the entire interior cell (dynamic 0xFF* spawns prioritized first).
        // - Exterior: all loose items within 15.0m of this NPC.
        struct NpcNearbyItem {
            const GroundItemCandidate* item;
            float distMeters;
        };
        std::vector<NpcNearbyItem> npcNearbyItems;
        if (!groundItems.empty()) {
            const auto npcPos = npc->GetPosition();
            for (const auto& gi : groundItems) {
                const float dM = npcPos.GetDistance(gi.pos) / WitnessResolver::kUnitsPerMeter;
                if (isInterior || dM <= 15.0f) {
                    npcNearbyItems.push_back({ &gi, dM });
                }
            }
            std::sort(npcNearbyItems.begin(), npcNearbyItems.end(),
                [](const NpcNearbyItem& a, const NpcNearbyItem& b) {
                    if (a.item->isDynamicSpawn != b.item->isDynamicSpawn) {
                        return a.item->isDynamicSpawn > b.item->isDynamicSpawn;
                    }
                    return a.distMeters < b.distMeters;
                });
            if (!isInterior && npcNearbyItems.size() > 32) {
                npcNearbyItems.resize(32);
            }
        }

        sig << npcId << ":"
            << (canSeePlayer ? 1 : 0)
            << (canHearPlayer ? 1 : 0)
            << (detectionLevel > 0 ? 1 : 0)
            << (npcInCombat ? 1 : 0)
            << (npcWeaponDrawn ? 1 : 0)
            << ":" << visibleCorpseIds.size()
            << ":" << npcNearbyItems.size() << ";";

        if (!firstObs) arr << ",";
        firstObs = false;

        std::string baseFormId;
        std::string voiceTypeId;
        if (auto* actorBase = npc->GetActorBase()) {
            baseFormId = WitnessResolver::FormatFormId(actorBase->GetFormID());
            RE::BGSVoiceType* vt = actorBase->GetVoiceType();
            if (!vt && actorBase->race) {
                const auto sex = actorBase->IsFemale() ? RE::SEXES::kFemale : RE::SEXES::kMale;
                vt = actorBase->race->defaultVoiceTypes[sex];
            }
            if (vt) {
                const char* edid = vt->GetFormEditorID();
                if (edid && edid[0] != '\0') {
                    voiceTypeId = edid;
                }
            }
        }

        arr << "{"
            << "\"npc_id\":\"" << EscapeJsonStr(npcId) << "\",";
        if (!baseFormId.empty()) {
            arr << "\"base_form_id\":\"" << EscapeJsonStr(baseFormId) << "\",";
        }
        if (!voiceTypeId.empty()) {
            arr << "\"voice_type\":\"" << EscapeJsonStr(voiceTypeId) << "\",";
        }
        const auto npcWorldPos = npc->GetPosition();
        const float wx = npcWorldPos.x / WitnessResolver::kUnitsPerMeter;
        const float wy = npcWorldPos.y / WitnessResolver::kUnitsPerMeter;
        const float wz = npcWorldPos.z / WitnessResolver::kUnitsPerMeter;

        arr << "\"npc_name\":\"" << EscapeJsonStr(npcName) << "\","
            << "\"location_id\":\"" << EscapeJsonStr(locationId) << "\","
            << "\"is_interior\":" << (isInterior ? "true" : "false") << ","
            << "\"can_see_player\":" << (canSeePlayer ? "true" : "false") << ","
            << "\"can_hear_player\":" << (canHearPlayer ? "true" : "false") << ","
            << "\"detection_level\":" << detectionLevel << ","
            << "\"distance_to_player_meters\":" << cand.distMeters << ","
            << "\"world_pos_meters\":[" << wx << "," << wy << "," << wz << "],"
            << "\"player_is_sneaking\":" << (playerSneaking ? "true" : "false") << ","
            << "\"player_weapon_drawn\":" << (playerWeaponDrawn ? "true" : "false") << ","
            << "\"player_in_combat\":" << (playerInCombat ? "true" : "false") << ","
            << "\"npc_in_combat\":" << (npcInCombat ? "true" : "false") << ","
            << "\"npc_weapon_drawn\":" << (npcWeaponDrawn ? "true" : "false") << ","
            << "\"npc_health_pct\":1.0,"
            << "\"npc_activity\":" << (npcInCombat ? "\"combat\"" : "null") << ",";

        // Structured sight: seen_entities
        arr << "\"seen_entities\":[";
        bool firstSeen = true;
        if (canSeePlayer) {
            arr << "{\"entity_id\":\"player\",\"label\":\"Player\",\"kind\":\"player\",\"distance_meters\":"
                << cand.distMeters << ",\"state_tags\":[";
            bool firstTag = true;
            if (playerSneaking) { arr << "\"sneaking\""; firstTag = false; }
            if (playerWeaponDrawn) { if (!firstTag) arr << ","; arr << "\"weapon_drawn\""; firstTag = false; }
            if (playerInCombat) { if (!firstTag) arr << ","; arr << "\"in_combat\""; }
            arr << "]}";
            firstSeen = false;
        }
        for (const auto& vc : visibleCorpses) {
            if (!firstSeen) arr << ",";
            firstSeen = false;
            arr << "{\"entity_id\":\"" << EscapeJsonStr(vc.first)
                << "\",\"label\":\"" << EscapeJsonStr(vc.second.first)
                << "\",\"kind\":\"corpse\",\"distance_meters\":" << vc.second.second
                << ",\"state_tags\":[\"dead\"]}";
        }
        arr << "],";

        // Structured hearing: heard_signals
        arr << "\"heard_signals\":[";
        if (canHearPlayer) {
            const char* sigKind = playerInCombat ? "combat" : (playerSneaking ? "faint_movement" : "footsteps");
            arr << "{\"source_id\":\"player\",\"signal_kind\":\"" << sigKind
                << "\",\"summary\":\"Player " << sigKind << " nearby\",\"distance_meters\":" << cand.distMeters
                << ",\"muffled_by_wall\":" << (!hasLosToPlayer ? "true" : "false") << "}";
        }
        arr << "],";

        arr << "\"nearby_living_npcs\":[],\"nearby_dead_npcs\":[";
        for (size_t i = 0; i < visibleCorpseIds.size(); ++i) {
            if (i > 0) arr << ",";
            arr << "\"" << EscapeJsonStr(visibleCorpseIds[i]) << "\"";
        }
        arr << "],\"nearby_items\":[";
        for (size_t i = 0; i < npcNearbyItems.size(); ++i) {
            if (i > 0) arr << ",";
            const auto& ni = npcNearbyItems[i];
            arr << "{\"ref_id\":\"" << EscapeJsonStr(ni.item->refId)
                << "\",\"name\":\"" << EscapeJsonStr(ni.item->name)
                << "\",\"item_kind\":\"" << EscapeJsonStr(ni.item->kind)
                << "\",\"distance_meters\":" << ni.distMeters << "}";
        }
        arr << "],\"updated_game_time\":" << std::setprecision(2) << gameHours << ",\"updated_wall_ms\":0}";
        arr << std::setprecision(1);

        // Append live social-authority snapshot for this NPC (M68-3)
        if (!firstAuth) authArr << ",";
        firstAuth = false;
        authArr << "{\"npc_id\":\"" << EscapeJsonStr(npcId) << "\",";
        if (!baseFormId.empty()) {
            authArr << "\"base_form_id\":\"" << EscapeJsonStr(baseFormId) << "\",";
        }
        authArr << "\"active_factions\":[";
        bool firstFac = true;
        npc->VisitFactions([&](RE::TESFaction* f, std::int8_t rank) -> bool {
            if (!f || rank < 0) return false;
            std::string ed = mapKnownAuthorityFactionEdid(f);
            if (ed.empty()) return false;
            if (!firstFac) authArr << ",";
            firstFac = false;
            authArr << "{\"form_id\":\"" << WitnessResolver::FormatFormId(f->GetFormID())
                    << "\",\"edid\":\"" << EscapeJsonStr(ed)
                    << "\",\"rank\":" << static_cast<int>(rank)
                    << ",\"is_vendor\":" << (f->IsVendor() ? "true" : "false") << "}";
            return false;
        });
        authArr << "],\"authority_links\":[";
        bool firstLink = true;
        if (auto* actorBase = npc->GetActorBase()) {
            if (actorBase->relationships) {
                for (auto* rel : *actorBase->relationships) {
                    if (!rel || !rel->assocType || !rel->npc1 || !rel->npc2) continue;
                    const char* kind = mapAuthorityAssocKind(rel->assocType->GetFormID());
                    if (!kind) continue;
                    bool isSuperior = (rel->npc1 == actorBase);
                    RE::TESNPC* other = isSuperior ? rel->npc2 : rel->npc1;
                    if (!other) continue;
                    if (!firstLink) authArr << ",";
                    firstLink = false;
                    authArr << "{\"target_actor_id\":\"" << WitnessResolver::FormatFormId(other->GetFormID())
                            << "\",\"assoc_kind\":\"" << kind
                            << "\",\"is_superior\":" << (isSuperior ? "true" : "false") << "}";
                }
            }
        }
        authArr << "]}";
    }
    arr << "]";
    authArr << "]";

    const std::string curSig = sig.str();
    const auto now = std::chrono::steady_clock::now();
    const bool heartbeatDue = (lastSendTime_.time_since_epoch().count() == 0)
        || (std::chrono::duration_cast<std::chrono::seconds>(now - lastSendTime_).count() >= 15);

    if (curSig != lastSignature_ || heartbeatDue) {
        lastSignature_ = curSig;
        lastSendTime_ = now;
        SidecarClient::GetSingleton()->SendPerceptionSnapshotJson(locationId, isInterior, gameHours, arr.str());
        if (!firstAuth) {
            SidecarClient::GetSingleton()->SendAuthoritySnapshotsJson(authArr.str());
        }
    }
}
