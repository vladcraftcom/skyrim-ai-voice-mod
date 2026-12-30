#include "GameCommandExecutor.h"
#include "ArtifactRuntimeTracker.h"
#include "SidecarClient.h"
#include "SpatialAudioPlayer.h"
#include "VanillaAiInterceptor.h"
#include "NpcWatchManager.h"
#include "WitnessResolver.h"
#include "RE/Skyrim.h"
#include "RE/B/BGSSaveLoadManager.h"
#include "RE/B/BookMenu.h"
#include "RE/F/FunctionArguments.h"
#include "RE/I/IMessageBoxCallback.h"
#include "RE/M/MessageBoxData.h"
#include "RE/M/MessageBoxMenu.h"
#include "RE/S/SendHUDMessage.h"
#include "RE/T/TESDataHandler.h"
#include "RE/T/TESGlobal.h"
#include "RE/T/TESObjectBOOK.h"
#include "RE/T/TESQuest.h"
#include "RE/U/UIMessage.h"
#include "RE/U/UIMessageDataFactory.h"
#include "RE/V/VirtualMachine.h"
#include "REL/Relocation.h"
#include "SKSE/API.h"
#include <cmath>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <mutex>
#include <sstream>
#include <unordered_map>
#include <vector>

namespace {
    void WriteExecLog(const std::string& message) {
        try {
            auto path = std::filesystem::path(std::getenv("USERPROFILE"));
            path /= "Documents";
            path /= "My Games";
            path /= "Skyrim Special Edition";
            path /= "SKSE";
            std::filesystem::create_directories(path);
            path /= "SkyrimAIVoiceMod_debug.txt";
            std::ofstream file(path, std::ios::app);
            if (file.is_open()) {
                file << "GameCommandExecutor: " << message << std::endl;
                file.close();
            }
        } catch (...) {}
    }

    // Dynamic in-inventory letter text registry for courier notes (M17).
    // Hooked into BookMenu::ProcessMessage (vfunc 0x04) so opening any dynamically created
    // courier note from the player's inventory displays the exact LLM/orchestrator letter text
    // inside Skyrim's native parchment BookMenu.
    struct CustomNoteEntry {
        RE::FormID formId{ 0 };
        std::string title;
        std::string text;
    };

    std::mutex g_customBooksMutex;
    std::unordered_map<RE::FormID, CustomNoteEntry> g_customBooks;
    std::string g_lastOpenedBookFormId;
    std::string g_lastOpenedBookDescription;
    bool g_bookMenuHookInstalled = false;

    using BookMenuProcessMessage_t = RE::UI_MESSAGE_RESULTS (*)(RE::BookMenu*, RE::UIMessage&);
    BookMenuProcessMessage_t g_origBookMenuProcessMessage = nullptr;

    RE::UI_MESSAGE_RESULTS HookedBookMenuProcessMessage(RE::BookMenu* a_this, RE::UIMessage& a_message) {
        if (a_message.type == RE::UI_MESSAGE_TYPE::kShow) {
            if (auto* targetBook = RE::BookMenu::GetTargetForm()) {
                std::string bookFormHex = WitnessResolver::FormatFormId(targetBook->GetFormID());
                std::string bookTitle = (targetBook->GetName() && targetBook->GetName()[0] != '\0')
                    ? std::string(targetBook->GetName())
                    : std::string();
                std::string customText;
                bool isCustomNote = false;
                {
                    std::lock_guard<std::mutex> lock(g_customBooksMutex);
                    auto it = g_customBooks.find(targetBook->GetFormID());
                    if (it != g_customBooks.end()) {
                        customText = it->second.text;
                        isCustomNote = true;
                        if (bookTitle.empty() && !it->second.title.empty()) {
                            bookTitle = it->second.title;
                        }
                    }
                }
                if (!customText.empty()) {
                    const char* oldPtr = RE::BookMenu::GetDescription().c_str();
                    std::string oldPreview = oldPtr ? std::string(oldPtr).substr(0, 60) : "<null>";
                    WriteExecLog("BookMenuHook: oldDesc='" + oldPreview + "' invModel=" +
                                 (targetBook->inventoryModel ? WitnessResolver::FormatFormId(targetBook->inventoryModel->GetFormID()) : "null"));
                    RE::BookMenu::GetDescription() = customText.c_str();
                    const char* applied = RE::BookMenu::GetDescription().c_str();
                    {
                        std::lock_guard<std::mutex> lock(g_customBooksMutex);
                        g_lastOpenedBookFormId = bookFormHex;
                        g_lastOpenedBookDescription = applied ? applied : "";
                    }
                    WriteExecLog("BookMenuHook: injecting custom letter text (" +
                                 std::to_string(customText.size()) + " bytes) for " + bookFormHex);
                }
                double gameHours = 0.0;
                if (auto* cal = RE::Calendar::GetSingleton()) {
                    gameHours = static_cast<double>(cal->GetHoursPassed());
                }
                SidecarClient::GetSingleton()->SendBookOpened(bookFormHex, bookTitle, isCustomNote, gameHours);
                WriteExecLog("BookMenuHook: emitted BookOpened form=" + bookFormHex +
                             " title='" + bookTitle + "' custom=" + (isCustomNote ? "true" : "false"));
            }
        }
        auto res = g_origBookMenuProcessMessage(a_this, a_message);
        if (a_message.type == RE::UI_MESSAGE_TYPE::kShow) {
            WriteExecLog("BookMenuHook: ProcessMessage(kShow) returned cleanly!");
        }
        return res;
    }

    RE::FormID ParseHexFormId(const std::string& hexStr);

    RE::TESNPC* ResolveSpawnableNpc(RE::TESDataHandler* dataHandler, const std::string& hex, const std::string& labelHint) {
        if (!dataHandler) return nullptr;
        auto isSafeVisibleNpc = [](RE::TESNPC* npc) -> bool {
            if (!npc || !npc->GetRace()) return false;
            if (npc->IsGhost()) return false;
            if (npc->IsUnique()) return false;
            if (npc->IsEssential() || npc->IsProtected()) return false;
            if (!npc->GetRace()->bodyPartData) return false;
            // Require a real outfit and reject known invisible/broken template NPCs (e.g. 0x000173C2 Stormcloak template)
            if (!npc->defaultOutfit || npc->GetFormID() == 0x000173C2) return false;
            // Reject invisible/test/dummy/template forms without real outfit/skin
            const char* edid = npc->GetFormEditorID();
            if (edid) {
                std::string e = edid;
                std::transform(e.begin(), e.end(), e.begin(), ::tolower);
                if (e.find("ghost") != std::string::npos ||
                    e.find("dummy") != std::string::npos ||
                    e.find("test") != std::string::npos ||
                    e.find("invisible") != std::string::npos ||
                    e.find("marker") != std::string::npos ||
                    e.find("lvl") != std::string::npos ||
                    e.find("corpse") != std::string::npos ||
                    e.find("dead") != std::string::npos) {
                    return false;
                }
            }
            return true;
        };

        RE::FormID fid = ParseHexFormId(hex);
        if (fid != 0) {
            if (auto* npc = RE::TESForm::LookupByID<RE::TESNPC>(fid); npc && isSafeVisibleNpc(npc)) {
                return npc;
            }
        }
        std::string lowerHint = labelHint;
        std::transform(lowerHint.begin(), lowerHint.end(), lowerHint.begin(), ::tolower);

        // M38-3 (journal#701, #704): Prefer verified, fully-clothed vanilla combatant FormIDs
        // so spawned skirmishers NEVER resolve to invisible/ghost/template forms.
        RE::FormID preferredId = 0;
        if (lowerHint.find("stormcloak") != std::string::npos) preferredId = 0x0002BF9E;      // Sons of Skyrim Soldier
        else if (lowerHint.find("imperial") != std::string::npos || lowerHint.find("legion") != std::string::npos || lowerHint.find("guard") != std::string::npos) preferredId = 0x0002BF9F; // Concrete clothed soldier/guard
        else if (lowerHint.find("bandit") != std::string::npos) preferredId = 0x00037CDF;     // Concrete clothed Bandit
        else if (lowerHint.find("wolf") != std::string::npos) preferredId = 0x00023AB7;       // Wolf
        else if (lowerHint.find("troll") != std::string::npos) preferredId = 0x00023ABA;      // Frost Troll
        if (preferredId != 0) {
            if (auto* npc = RE::TESForm::LookupByID<RE::TESNPC>(preferredId); npc && isSafeVisibleNpc(npc)) {
                return npc;
            }
        }

        std::string keyword = lowerHint;
        if (lowerHint.find("troll") != std::string::npos) keyword = "troll";
        else if (lowerHint.find("orc") != std::string::npos) keyword = "orc";
        else if (lowerHint.find("wolf") != std::string::npos) keyword = "wolf";
        else if (lowerHint.find("draugr") != std::string::npos) keyword = "draugr";
        else if (lowerHint.find("guard") != std::string::npos) keyword = "guard";
        else if (lowerHint.find("scout") != std::string::npos) keyword = "guard";
        else if (lowerHint.find("stormcloak") != std::string::npos) keyword = "stormcloak";
        else if (lowerHint.find("imperial") != std::string::npos) keyword = "imperial";
        else if (lowerHint.find("bandit") != std::string::npos) keyword = "bandit";
        else if (lowerHint.find("hunter") != std::string::npos) keyword = "hunter";
        else if (auto sp = lowerHint.find(' '); sp != std::string::npos) keyword = lowerHint.substr(0, sp);

        RE::TESNPC* safeGuardFallback = nullptr;
        RE::TESNPC* banditFallback = nullptr;
        for (auto* npc : dataHandler->GetFormArray<RE::TESNPC>()) {
            if (!isSafeVisibleNpc(npc)) continue;
            if (!npc->GetName() || npc->GetName()[0] == '\0') continue;
            if (!npc->defaultOutfit) continue;
            std::string n = npc->GetName();
            std::transform(n.begin(), n.end(), n.begin(), ::tolower);
            if (!keyword.empty() && n.find(keyword) != std::string::npos) {
                return npc;
            }
            if (!safeGuardFallback && (n.find("guard") != std::string::npos || n.find("soldier") != std::string::npos)) {
                safeGuardFallback = npc;
            }
            if (!banditFallback && n.find("bandit") != std::string::npos) {
                banditFallback = npc;
            }
        }
        // Never silently fall back to a hostile Bandit when no bandit was requested (journal#980)
        return (lowerHint.find("bandit") != std::string::npos) ? banditFallback : (safeGuardFallback ? safeGuardFallback : banditFallback);
    }

    std::string EscapeJsonVal(const std::string& input) {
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
                    if (static_cast<unsigned char>(c) >= 0x20) out += c;
                    break;
            }
        }
        return out;
    }

    std::string ExtractJsonString(const std::string& json, const std::string& field) {
        std::string key = "\"" + field + "\"";
        size_t pos = json.find(key);
        if (pos == std::string::npos) return "";
        pos = json.find(':', pos + key.size());
        if (pos == std::string::npos) return "";
        while (pos + 1 < json.size() && (json[pos + 1] == ' ' || json[pos + 1] == '\t')) ++pos;
        if (pos + 1 >= json.size() || json[pos + 1] != '"') return "";
        std::string out;
        for (size_t i = pos + 2; i < json.size(); ++i) {
            if (json[i] == '\\' && i + 1 < json.size()) {
                char next = json[++i];
                if (next == 'n') out += '\n';
                else if (next == 't') out += '\t';
                else out += next;
            } else if (json[i] == '"') {
                break;
            } else {
                out += json[i];
            }
        }
        return out;
    }

    double ExtractJsonNumber(const std::string& json, const std::string& field, double fallback) {
        std::string key = "\"" + field + "\"";
        size_t pos = json.find(key);
        if (pos == std::string::npos) return fallback;
        pos = json.find(':', pos + key.size());
        if (pos == std::string::npos) return fallback;
        const char* start = json.c_str() + pos + 1;
        char* end = nullptr;
        double val = std::strtod(start, &end);
        return (end != start) ? val : fallback;
    }

    bool ExtractJsonBool(const std::string& json, const std::string& field, bool fallback) {
        std::string key = "\"" + field + "\"";
        size_t pos = json.find(key);
        if (pos == std::string::npos) return fallback;
        pos = json.find(':', pos + key.size());
        if (pos == std::string::npos) return fallback;
        while (pos + 1 < json.size() && (json[pos + 1] == ' ' || json[pos + 1] == '\t')) ++pos;
        if (json.compare(pos + 1, 4, "true") == 0) return true;
        if (json.compare(pos + 1, 5, "false") == 0) return false;
        return fallback;
    }

    RE::FormID ParseHexFormId(const std::string& hexStr) {
        if (hexStr.empty()) return 0;
        // M69-2 (journal#1191): Strictly require the ENTIRE string to be a valid hex FormID
        // (optional 0x/0X prefix + 1..8 hex digits, nothing else). Prevents item names like
        // "Arcane Link Staff" from partial-parsing leading 'A' as 0x0000000A (Lockpick)!
        size_t start = 0;
        while (start < hexStr.size() && (hexStr[start] == ' ' || hexStr[start] == '\t')) ++start;
        size_t end = hexStr.size();
        while (end > start && (hexStr[end - 1] == ' ' || hexStr[end - 1] == '\t')) --end;
        if (start >= end) return 0;
        std::string s = hexStr.substr(start, end - start);
        size_t hexStart = 0;
        if (s.size() >= 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) {
            hexStart = 2;
        }
        const size_t hexLen = s.size() - hexStart;
        if (hexLen == 0 || hexLen > 8) return 0;
        for (size_t i = hexStart; i < s.size(); ++i) {
            unsigned char ch = static_cast<unsigned char>(s[i]);
            const bool isHex = (ch >= '0' && ch <= '9')
                || (ch >= 'a' && ch <= 'f')
                || (ch >= 'A' && ch <= 'F');
            if (!isHex) return 0;
        }
        try {
            return static_cast<RE::FormID>(std::stoul(s.substr(hexStart), nullptr, 16));
        } catch (...) {
            return 0;
        }
    }

    RE::Actor* ResolveActorByIdOrPlayer(const std::string& id) {
        if (id.empty() || id == "player") {
            return RE::PlayerCharacter::GetSingleton();
        }
        RE::FormID fid = ParseHexFormId(id);
        if (fid == 0) return RE::PlayerCharacter::GetSingleton();
        if (auto* form = RE::TESForm::LookupByID(fid)) {
            if (auto* actor = form->As<RE::Actor>()) {
                return actor;
            }
        }
        return RE::PlayerCharacter::GetSingleton();
    }

    // Strict actor resolver for ApproachActor: NEVER silently falls back to PlayerCharacter
    // when a target NPC FormID is a BaseFormID or not loaded! Resolves live RefID first,
    // then scans highActorHandles for a loaded Actor matching BaseFormID.
    RE::Actor* ResolveActorStrict(const std::string& id) {
        if (id == "player") {
            return RE::PlayerCharacter::GetSingleton();
        }
        RE::FormID fid = ParseHexFormId(id);
        if (fid == 0) return nullptr;
        if (auto* form = RE::TESForm::LookupByID(fid)) {
            if (auto* actor = form->As<RE::Actor>()) {
                return actor;
            }
        }
        if (auto* procLists = RE::ProcessLists::GetSingleton()) {
            for (const auto& handle : procLists->highActorHandles) {
                auto actorPtr = handle.get();
                auto* actor = actorPtr.get();
                if (!actor || actor->IsDisabled() || actor->IsDeleted()) continue;
                if (auto* base = actor->GetActorBase(); base && base->GetFormID() == fid) {
                    return actor;
                }
            }
        }
        return nullptr;
    }
}

GameCommandExecutor* GameCommandExecutor::GetSingleton() {
    static GameCommandExecutor instance;
    return &instance;
}

bool GameCommandExecutor::IsRegisteredCourierNote(uint32_t formId) const {
    std::lock_guard<std::mutex> lock(g_customBooksMutex);
    return g_customBooks.find(static_cast<RE::FormID>(formId)) != g_customBooks.end();
}

void GameCommandExecutor::InstallHooks() {
    if (g_bookMenuHookInstalled) return;
    try {
        REL::Relocation<std::uintptr_t> vtbl{ RE::VTABLE_BookMenu[0] };
        g_origBookMenuProcessMessage = reinterpret_cast<BookMenuProcessMessage_t>(
            vtbl.write_vfunc(0x04, HookedBookMenuProcessMessage)
        );
        g_bookMenuHookInstalled = (g_origBookMenuProcessMessage != nullptr);
        WriteExecLog(std::string("InstallHooks: BookMenu::ProcessMessage vfunc 0x04 ") +
                     (g_bookMenuHookInstalled ? "INSTALLED" : "FAILED"));
    } catch (...) {
        WriteExecLog("InstallHooks: exception installing BookMenu hook");
    }
}

bool GameCommandExecutor::DispatchCommandJson(const std::string& json) {
    if (json.find("\"type\":\"load_save\"") != std::string::npos) {
        std::string reqId = ExtractJsonString(json, "request_id");
        std::string saveName = ExtractJsonString(json, "save_name");
        ExecuteLoadSave(reqId, saveName);
        return true;
    }
    if (json.find("\"type\":\"show_notification\"") != std::string::npos) {
        std::string text = ExtractJsonString(json, "text");
        ExecuteShowNotification(text);
        return true;
    }
    if (json.find("\"type\":\"set_universal_mortality\"") != std::string::npos) {
        ExecuteSetUniversalMortality(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_branching_npc\"") != std::string::npos) {
        ExecuteSpawnBranchingNpc(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_actor\"") != std::string::npos) {
        ExecuteSpawnActor(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_skirmish\"") != std::string::npos) {
        ExecuteSpawnSkirmish(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_custom_item\"") != std::string::npos) {
        ExecuteSpawnCustomItem(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_item\"") != std::string::npos) {
        ExecuteSpawnItem(json);
        return true;
    }
    if (json.find("\"type\":\"spawn_courier_note\"") != std::string::npos) {
        ExecuteSpawnCourierNote(json);
        return true;
    }
    if (json.find("\"type\":\"transfer_currency\"") != std::string::npos) {
        ExecuteTransferCurrency(json);
        return true;
    }
    if (json.find("\"type\":\"request_player_consent\"") != std::string::npos) {
        ExecuteRequestPlayerConsent(json);
        return true;
    }
    if (json.find("\"type\":\"look_at\"") != std::string::npos) {
        ExecuteLookAt(json);
        return true;
    }
    if (json.find("\"type\":\"show_ai_cost_menu\"") != std::string::npos) {
        ExecuteShowAiCostMenu(json);
        return true;
    }
    if (json.find("\"type\":\"npc_speak_ambient\"") != std::string::npos) {
        ExecuteNpcSpeakAmbient(json);
        return true;
    }
    if (json.find("\"type\":\"npc_speak\"") != std::string::npos) {
        ExecuteNpcSpeak(json);
        return true;
    }
    if (json.find("\"type\":\"teleport_to_location\"") != std::string::npos) {
        ExecuteTeleportToLocation(json);
        return true;
    }
    if (json.find("\"type\":\"move_npc_to_player\"") != std::string::npos) {
        ExecuteMoveNpcToPlayer(json);
        return true;
    }
    if (json.find("\"type\":\"approach_actor\"") != std::string::npos) {
        ExecuteApproachActor(json);
        return true;
    }
    if (json.find("\"type\":\"flee_from_actor\"") != std::string::npos) {
        ExecuteFleeFromActor(json);
        return true;
    }
    if (json.find("\"type\":\"approach_object\"") != std::string::npos) {
        ExecuteApproachObject(json);
        return true;
    }
    if (json.find("\"type\":\"pickup_item\"") != std::string::npos) {
        ExecutePickupItem(json);
        return true;
    }
    if (json.find("\"type\":\"drop_item\"") != std::string::npos) {
        ExecuteDropItem(json);
        return true;
    }
    if (json.find("\"type\":\"transfer_item\"") != std::string::npos) {
        ExecuteTransferItem(json);
        return true;
    }
    if (json.find("\"type\":\"open_npc_inventory\"") != std::string::npos) {
        ExecuteOpenNpcInventory(json);
        return true;
    }
    if (json.find("\"type\":\"close_menu\"") != std::string::npos) {
        ExecuteCloseMenu(json);
        return true;
    }
    if (json.find("\"type\":\"set_npc_ai_lease\"") != std::string::npos) {
        ExecuteSetNpcAiLease(json);
        return true;
    }
    if (json.find("\"type\":\"watch_actors\"") != std::string::npos) {
        ExecuteWatchActors(json);
        return true;
    }
    if (json.find("\"type\":\"director_cam\"") != std::string::npos) {
        ExecuteDirectorCam(json);
        return true;
    }
    if (json.find("\"type\":\"set_god_mode\"") != std::string::npos) {
        ExecuteSetGodMode(json);
        return true;
    }
    if (json.find("\"type\":\"set_timescale\"") != std::string::npos) {
        ExecuteSetTimescale(json);
        return true;
    }
    if (json.find("\"type\":\"execute_world_action\"") != std::string::npos) {
        ExecuteWorldAction(json);
        return true;
    }
    if (json.find("\"type\":\"npc_audio_stream_start\"") != std::string::npos) {
        ExecuteNpcAudioStreamStart(json);
        return true;
    }
    if (json.find("\"type\":\"npc_audio_stream_chunk\"") != std::string::npos) {
        ExecuteNpcAudioStreamChunk(json);
        return true;
    }
    if (json.find("\"type\":\"npc_audio_stream_end\"") != std::string::npos) {
        ExecuteNpcAudioStreamEnd(json);
        return true;
    }
    if (json.find("\"type\":\"set_player_state\"") != std::string::npos) {
        ExecuteSetPlayerState(json);
        return true;
    }
    if (json.find("\"type\":\"simulate_attack_npc\"") != std::string::npos) {
        ExecuteSimulateAttackNpc(json);
        return true;
    }
    if (json.find("\"type\":\"query_game_state\"") != std::string::npos) {
        ExecuteQueryGameState(json);
        return true;
    }
    if (json.find("\"type\":\"bind_native_quest_slot\"") != std::string::npos) {
        ExecuteBindNativeQuestSlot(json);
        return true;
    }
    if (json.find("\"type\":\"advance_native_quest_slot\"") != std::string::npos) {
        ExecuteAdvanceNativeQuestSlot(json);
        return true;
    }
    if (json.find("\"type\":\"complete_native_quest_slot\"") != std::string::npos) {
        ExecuteCompleteNativeQuestSlot(json);
        return true;
    }
    if (json.find("\"type\":\"fail_native_quest_slot\"") != std::string::npos) {
        ExecuteFailNativeQuestSlot(json);
        return true;
    }
    if (json.find("\"type\":\"grant_spell\"") != std::string::npos) {
        ExecuteGrantSpell(json);
        return true;
    }
    if (json.find("\"type\":\"grant_shout\"") != std::string::npos) {
        ExecuteGrantShout(json);
        return true;
    }
    if (json.find("\"type\":\"grant_skill_xp\"") != std::string::npos) {
        ExecuteGrantSkillXp(json);
        return true;
    }
    if (json.find("\"type\":\"grant_perk_points\"") != std::string::npos) {
        ExecuteGrantPerkPoints(json);
        return true;
    }
    if (json.find("\"type\":\"set_follow_player\"") != std::string::npos) {
        ExecuteSetFollowPlayer(json);
        return true;
    }
    return false;
}

void GameCommandExecutor::ExecuteLoadSave(const std::string& requestId, const std::string& saveName) {
    std::string stem = saveName;
    if (stem.size() > 4) {
        std::string tail = stem.substr(stem.size() - 4);
        if (tail == ".ess" || tail == ".ESS") {
            stem = stem.substr(0, stem.size() - 4);
        }
    }

    if (stem.empty()) {
        SidecarClient::GetSingleton()->SendCommandAck(
            requestId, "load_save", false, "Empty save_name", "{}");
        return;
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            requestId, "load_save", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    WriteExecLog("Scheduling BGSSaveLoadManager::Load(" + stem + ")");
    taskIfc->AddTask([requestId, stem]() {
        auto* mgr = RE::BGSSaveLoadManager::GetSingleton();
        if (!mgr) {
            WriteExecLog("ERROR: BGSSaveLoadManager singleton is null");
            SidecarClient::GetSingleton()->SendCommandAck(
                requestId, "load_save", false, "BGSSaveLoadManager::GetSingleton() is null", "{}");
            return;
        }
        mgr->PopulateSaveList();
        mgr->Load(stem.c_str(), false);
        WriteExecLog("BGSSaveLoadManager::Load(" + stem + ", false) invoked successfully");
        SidecarClient::GetSingleton()->SendCommandAck(
            requestId,
            "load_save",
            true,
            "Invoked BGSSaveLoadManager::Load(" + stem + ")",
            "{\"save_name\":\"" + EscapeJsonVal(stem) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteShowNotification(const std::string& text) {
    if (text.empty()) return;
    if (auto* taskIfc = SKSE::GetTaskInterface()) {
        taskIfc->AddTask([text]() {
            RE::SendHUDMessage::ShowHUDMessage(text.c_str());
        });
    }
}

void GameCommandExecutor::ExecuteSpawnActor(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string baseFormHex = ExtractJsonString(json, "base_form_id");
    std::string nearActorId = ExtractJsonString(json, "near_actor_id");
    float distMeters = static_cast<float>(ExtractJsonNumber(json, "distance_meters", 5.0));
    int count = static_cast<int>(ExtractJsonNumber(json, "count", 1.0));
    if (count < 1) count = 1;
    if (count > 8) count = 8;
    bool hostile = ExtractJsonBool(json, "hostile", false);
    std::string customName = ExtractJsonString(json, "custom_name");

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_actor", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, baseFormHex, nearActorId, distMeters, count, hostile, customName]() {
        auto* anchor = ResolveActorByIdOrPlayer(nearActorId);
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!anchor || !dataHandler) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "Anchor actor or TESDataHandler unavailable", "{}");
            return;
        }
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        RE::TESBoundObject* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESNPC>(baseId) : nullptr;
        if (!baseObj) {
            baseObj = ResolveSpawnableNpc(dataHandler, baseFormHex, customName);
        }
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "Base form not found: " + baseFormHex, "{}");
            return;
        }

        auto* cell = anchor->GetParentCell();
        auto* world = anchor->GetWorldspace();
        if (!cell) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "Anchor parent cell is null", "{}");
            return;
        }

        // Never spawn hostile raiders/bandits inside peaceful walled cities or interiors (journal#980),
        // and NEVER spawn ambient squads/unnamed agents inside interior cells (e.g. Dragonsreach Hall)!
        const bool isInterior = cell->IsInteriorCell();
        if (isInterior && (hostile || count > 1 || customName.empty())) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", true,
                "Skipped squad/unnamed actor spawn inside interior cell",
                "{\"skipped_interior\":true}");
            return;
        }
        if (hostile) {
            std::string worldEdid = (world && world->GetFormEditorID()) ? std::string(world->GetFormEditorID()) : "";
            std::string worldLower = worldEdid;
            std::transform(worldLower.begin(), worldLower.end(), worldLower.begin(), ::tolower);
            const bool isWalledCity =
                worldLower == "whiterunworld" ||
                worldLower == "solitudeworld" ||
                worldLower == "windhelmworld" ||
                worldLower == "riftenworld" ||
                worldLower == "markarthworld";
            if (isWalledCity) {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "spawn_actor", true,
                    "Skipped hostile spawn inside peaceful city (" + worldEdid + ")",
                    "{\"skipped_peaceful_city\":true}");
                return;
            }
        }

        const auto anchorPos = anchor->GetPosition();
        const float heading = anchor->GetAngleZ();
        const float distUnits = distMeters * WitnessResolver::kUnitsPerMeter;
        auto* player = RE::PlayerCharacter::GetSingleton();

        std::vector<std::string> spawnedIds;
        for (int i = 0; i < count; ++i) {
            float angle = heading + static_cast<float>(i) * 0.35f;
            RE::NiPoint3 pos{
                anchorPos.x + std::sin(angle) * distUnits,
                anchorPos.y + std::cos(angle) * distUnits,
                anchorPos.z + 16.0f
            };
            RE::NiPoint3 rot{ 0.0f, 0.0f, heading + 3.14159f };
            auto handle = dataHandler->CreateReferenceAtLocation(
                baseObj, pos, rot, cell, world, nullptr, nullptr, RE::ObjectRefHandle{}, false, false);
            if (auto refPtr = handle.get(); auto* ref = refPtr.get()) {
                ref->MoveToNearestNavmesh();
                // Force full 3D mesh, Havok collision, AI, and mortality (fixes invisible immortal ghost spawn, journal#980)
                if (!ref->Get3D()) {
                    ref->Load3D(false);
                }
                if (!customName.empty()) {
                    ref->SetDisplayName(RE::BSFixedString(customName.c_str()), true);
                }
                if (auto* spawnedActor = ref->As<RE::Actor>()) {
                    spawnedActor->GetActorRuntimeData().boolFlags.reset(RE::Actor::BOOL_FLAGS::kEssential);
                    spawnedActor->GetActorRuntimeData().boolFlags.reset(RE::Actor::BOOL_FLAGS::kProtected);
                    spawnedActor->EnableAI(true);
                    spawnedActor->EvaluatePackage(false, false);
                    if (hostile && player) {
                        spawnedActor->StartCombat(player);
                    }
                }
                spawnedIds.push_back(WitnessResolver::FormatFormId(ref->GetFormID()));
            }
        }

        if (spawnedIds.empty()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "CreateReferenceAtLocation returned null handle", "{}");
            return;
        }

        std::ostringstream data;
        data << "{\"form_id\":\"" << spawnedIds[0] << "\",\"spawned_ids\":[";
        for (size_t i = 0; i < spawnedIds.size(); ++i) {
            if (i > 0) data << ",";
            data << "\"" << spawnedIds[i] << "\"";
        }
        data << "],\"count\":" << spawnedIds.size() << "}";

        WriteExecLog("SpawnActor ok: base=" + baseFormHex + " first=" + spawnedIds[0]);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_actor", true, "Spawned " + std::to_string(spawnedIds.size()) + " actor(s)", data.str());
    });
}

void GameCommandExecutor::ExecuteSpawnItem(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string baseFormHex = ExtractJsonString(json, "base_form_id");
    std::string targetActorId = ExtractJsonString(json, "target_actor_id");
    std::string nearActorId = ExtractJsonString(json, "near_actor_id");
    int count = static_cast<int>(ExtractJsonNumber(json, "count", 1.0));
    if (count < 1) count = 1;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_item", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, baseFormHex, targetActorId, nearActorId, count]() {
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        auto* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESBoundObject>(baseId) : nullptr;
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_item", false, "Item base form not found: " + baseFormHex, "{}");
            return;
        }

        if (!targetActorId.empty()) {
            auto* target = ResolveActorByIdOrPlayer(targetActorId);
            if (!target) {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "spawn_item", false, "Target actor not found: " + targetActorId, "{}");
                return;
            }
            target->AddObjectToContainer(baseObj, nullptr, count, nullptr);
            std::string targetHex = (target == RE::PlayerCharacter::GetSingleton())
                ? "player"
                : WitnessResolver::FormatFormId(target->GetFormID());
            WriteExecLog("SpawnItem inventory ok: base=" + baseFormHex + " count=" + std::to_string(count) + " target=" + targetHex);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "spawn_item",
                true,
                "Added " + std::to_string(count) + "x " + baseFormHex + " to " + targetHex,
                "{\"mode\":\"inventory\",\"target_actor_id\":\"" + targetHex + "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) + "\",\"count\":" + std::to_string(count) + "}"
            );
            return;
        }

        auto* anchor = ResolveActorByIdOrPlayer(nearActorId);
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!anchor || !dataHandler || !anchor->GetParentCell()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_item", false, "Anchor or TESDataHandler unavailable", "{}");
            return;
        }

        const auto anchorPos = anchor->GetPosition();
        const float heading = anchor->GetAngleZ();
        const float distUnits = 1.5f * WitnessResolver::kUnitsPerMeter;
        RE::NiPoint3 pos{
            anchorPos.x + std::sin(heading) * distUnits,
            anchorPos.y + std::cos(heading) * distUnits,
            anchorPos.z + 40.0f
        };
        RE::NiPoint3 rot{ 0.0f, 0.0f, 0.0f };
        auto handle = dataHandler->CreateReferenceAtLocation(
            baseObj, pos, rot, anchor->GetParentCell(), anchor->GetWorldspace(),
            nullptr, nullptr, RE::ObjectRefHandle{}, false, false);
        auto refPtr = handle.get();
        auto* ref = refPtr.get();
        if (!ref) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_item", false, "CreateReferenceAtLocation returned null handle", "{}");
            return;
        }

        std::string spawnedHex = WitnessResolver::FormatFormId(ref->GetFormID());
        WriteExecLog("SpawnItem world ok: base=" + baseFormHex + " spawned=" + spawnedHex);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_item",
            true,
            "Spawned item " + baseFormHex + " in world (" + spawnedHex + ")",
            "{\"mode\":\"world\",\"form_id\":\"" + spawnedHex + "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) + "\",\"count\":" + std::to_string(count) + "}"
        );
    });
}

void GameCommandExecutor::ExecuteSpawnCourierNote(const std::string& json) {
    // Extract from inner "payload" object so "body" doesn't match the outer Envelope.body field!
    size_t payloadPos = json.find("\"payload\"");
    std::string pjson = (payloadPos != std::string::npos) ? json.substr(payloadPos) : json;
    std::string reqId = ExtractJsonString(pjson, "request_id");
    std::string title = ExtractJsonString(pjson, "title");
    std::string sender = ExtractJsonString(pjson, "sender");
    std::string body = ExtractJsonString(pjson, "body");
    if (title.empty()) title = "Courier's Letter";

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_courier_note", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, title, sender, body]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!player || !dataHandler) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_courier_note", false, "Player or TESDataHandler unavailable", "{}");
            return;
        }

        // Verified Skyrim.esm WICourier FormIDs (extracted directly from Skyrim.esm binary):
        // - QUST WICourier: 0x00039F82
        // - REFR WICourierContainerRef: 0x00039FB9
        // - ACHR WICourierNPCRef: 0x00039FB7
        // - GLOB WICourierItemCount: 0x00039FBB
        auto* courierQuest = RE::TESForm::LookupByID<RE::TESQuest>(0x00039F82);
        auto* courierContainer = RE::TESForm::LookupByID<RE::TESObjectREFR>(0x00039FB9);
        auto* courierActor = RE::TESForm::LookupByID<RE::Actor>(0x00039FB7);

        // Pick a real vanilla parchment note/letter TESObjectBOOK (non-skill, non-spell, with BOTH
        // a valid 3D world model `TESModel` AND valid 3D `inventoryModel`) so dropping the cloned
        // letter from inventory spawns a visible, pickable 3D note in the world (M26-4, fixes #508).
        RE::TESObjectBOOK* baseNote = nullptr;
        for (auto* book : dataHandler->GetFormArray<RE::TESObjectBOOK>()) {
            if (book && book->inventoryModel && book->GetModel() && book->GetModel()[0] != '\0' &&
                !book->TeachesSkill() && !book->TeachesSpell() &&
                book->GetName() && book->GetName()[0] != '\0') {
                std::string bname = book->GetName();
                if (bname.find("Letter") != std::string::npos || bname.find("Note") != std::string::npos) {
                    baseNote = book;
                    break;
                }
            }
        }
        if (!baseNote) {
            for (auto* book : dataHandler->GetFormArray<RE::TESObjectBOOK>()) {
                if (book && book->inventoryModel && book->GetModel() && book->GetModel()[0] != '\0' &&
                    !book->TeachesSkill() && !book->TeachesSpell()) {
                    baseNote = book;
                    break;
                }
            }
        }
        if (!baseNote) {
            auto& books = dataHandler->GetFormArray<RE::TESObjectBOOK>();
            if (!books.empty()) baseNote = books.front();
        }

        if (!baseNote) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_courier_note", false, "No TESObjectBOOK note template found", "{}");
            return;
        }

        bool duplicatedForm = false;
        RE::TESObjectBOOK* noteForm = nullptr;
        if (auto* dup = baseNote->CreateDuplicateForm(false, nullptr)) {
            noteForm = dup->As<RE::TESObjectBOOK>();
            duplicatedForm = (noteForm != nullptr);
        }
        if (!noteForm) {
            noteForm = baseNote;
        }
        if (!noteForm->inventoryModel) {
            noteForm->inventoryModel = baseNote->inventoryModel;
        }
        // M26-4 (fixes journal#508): Guarantee valid 3D world mesh, bounding box, positive weight/value,
        // and playable flags so dropping the note from inventory renders a real physical 3D parchment.
        if (!noteForm->GetModel() || noteForm->GetModel()[0] == '\0') {
            const char* worldModel = (baseNote->GetModel() && baseNote->GetModel()[0] != '\0')
                ? baseNote->GetModel()
                : "Clutter\\Books\\Note01.nif";
            noteForm->SetModel(worldModel);
        }
        noteForm->boundData = baseNote->boundData;
        if (noteForm->weight <= 0.0f) {
            noteForm->weight = (baseNote->weight > 0.0f) ? baseNote->weight : 0.1f;
        }
        if (noteForm->value <= 0) {
            noteForm->value = (baseNote->value > 0) ? baseNote->value : 1;
        }
        noteForm->formFlags &= ~static_cast<std::uint32_t>(RE::TESForm::RecordFlags::kDeleted);
        noteForm->formFlags &= ~static_cast<std::uint32_t>(RE::TESForm::RecordFlags::kDisabled);

        noteForm->SetFullName(title.c_str());

        // Replace any residual `{player}` placeholder with the actual player character name.
        std::string resolvedBody = body;
        if (const char* pName = player->GetName(); pName && pName[0] != '\0') {
            const std::string placeholder = "{player}";
            size_t pos = 0;
            while ((pos = resolvedBody.find(placeholder, pos)) != std::string::npos) {
                resolvedBody.replace(pos, placeholder.size(), pName);
                pos += std::strlen(pName);
            }
        }

        // Format the full dynamic letter text and bind it to this note's FormID so BookMenu
        // renders our exact text + antique crimson AI-mod wax seal whenever the player opens the note.
        auto containsCyrillic = [](const std::string& s) -> bool {
            for (size_t i = 0; i + 1 < s.size(); ++i) {
                const unsigned char b0 = static_cast<unsigned char>(s[i]);
                const unsigned char b1 = static_cast<unsigned char>(s[i + 1]);
                if ((b0 == 0xD0 && b1 >= 0x80 && b1 <= 0xBF) ||
                    (b0 == 0xD1 && b1 >= 0x80 && b1 <= 0x9F)) {
                    return true;
                }
            }
            return false;
        };
        auto utf8CharCount = [](const std::string& s) -> size_t {
            size_t count = 0;
            for (unsigned char c : s) {
                if ((c & 0xC0) != 0x80) {
                    ++count;
                }
            }
            return count;
        };

        auto truncateUtf8 = [](const std::string& s, size_t maxChars) -> std::string {
            size_t chars = 0;
            size_t bytePos = 0;
            while (bytePos < s.size() && chars < maxChars) {
                unsigned char c = static_cast<unsigned char>(s[bytePos]);
                size_t step = (c < 0x80) ? 1 : ((c & 0xE0) == 0xC0 ? 2 : ((c & 0xF0) == 0xE0 ? 3 : 4));
                if (bytePos + step > s.size()) break;
                bytePos += step;
                ++chars;
            }
            if (bytePos >= s.size()) return s;
            std::string cut = s.substr(0, bytePos);
            size_t lastSpace = cut.find_last_of(" \n\t");
            if (lastSpace != std::string::npos && lastSpace > bytePos / 2) {
                cut.resize(lastSpace);
            }
            return cut + "...";
        };

        const bool isCyrillic =
            containsCyrillic(title) || containsCyrillic(resolvedBody) || containsCyrillic(sender);
        // Keep body concise enough that the bottom-right crimson wax seal NEVER overflows onto Page 2.
        std::string displayBody = (utf8CharCount(resolvedBody) > 260)
            ? truncateUtf8(resolvedBody, 255)
            : resolvedBody;
        std::string fullLetter = title;
        if (!sender.empty()) {
            fullLetter += (isCyrillic ? "\nОт: " : "\nFrom: ") + sender;
        }
        if (!displayBody.empty()) {
            fullLetter += "\n\n" + displayBody;
        }
        // Bottom-right crimson wax seal with adaptive sizing (keeping 1.14x width/height ratio
        // to compensate for Skyrim BookMenu's vertical stretch so it renders 1:1 round on Page 1).
        const size_t charCount = utf8CharCount(title) + utf8CharCount(sender) + utf8CharCount(displayBody);
        int sealW = 228;
        int sealH = 200;
        if (charCount > 220) {
            sealW = 160;
            sealH = 140;
        } else if (charCount > 160) {
            sealW = 194;
            sealH = 170;
        }
        fullLetter += "\n<p align='right'><img src='img://Textures/Interface/Books/SkyrimAIVoiceMod_Seal.dds' width='" +
            std::to_string(sealW) + "' height='" + std::to_string(sealH) + "'></p>";
        {
            std::lock_guard<std::mutex> lock(g_customBooksMutex);
            g_customBooks[noteForm->GetFormID()] = CustomNoteEntry{
                noteForm->GetFormID(),
                title,
                fullLetter
            };
        }

        // Authentic vanilla WICourier delivery ("I've been looking for you. Got something I'm supposed to deliver..."):
        // 1. Place the dynamic note directly in WICourierContainerRef (0x00039FB9).
        // 2. Increment global WICourierItemCount (0x00039FBB) so WICourierDeliverToPlayer (0x00039FC0)
        //    condition `GetGlobalValue(WICourierItemCount) >= 1` is satisfied.
        // 3. Ensure WICourier quest (0x00039F82) is running.
        // 4. Force WICourier's Location alias (ALLS id=1) to the player's current BGSLocation via
        //    Papyrus `LocationAlias.ForceLocationTo(curLoc)` so `GetInCurrentLocAlias(1) == 1` is
        //    satisfied immediately without requiring a cell/location transition, then re-evaluate
        //    the Courier's AI package on the main thread via the Papyrus completion callback.
        // 5. Enable & position WICourierNPCRef (0x00039FB7) ~6m in front of the player facing them.
        // M26-4 (#509, #539, #536): Track active mortal courier RefID so assaulted, fleeing, or
        // slain couriers never soft-lock future deliveries — a fresh mortal replacement courier is
        // spawned on demand, and after delivering all letters the courier clears LocationAlias and
        // walks away naturally instead of standing frozen beside the player.
        static std::atomic<RE::FormID> g_activeCourierRefId{ 0x00039FB7 };
        auto makeCourierMortal = [](RE::Actor* a) {
            if (!a) return;
            a->GetActorRuntimeData().boolFlags.reset(RE::Actor::BOOL_FLAGS::kEssential);
            if (auto* base = a->GetActorBase()) {
                base->actorData.actorBaseFlags.reset(
                    RE::ACTOR_BASE_DATA::Flag::kEssential,
                    RE::ACTOR_BASE_DATA::Flag::kProtected);
            }
        };

        bool backupCourierSpawned = false;
        RE::Actor* activeCourier = RE::TESForm::LookupByID<RE::Actor>(g_activeCourierRefId.load());
        if (!activeCourier) {
            activeCourier = courierActor;
        }
        const bool courierUnavailable =
            !activeCourier ||
            activeCourier->IsDead() ||
            activeCourier->IsHostileToActor(player) ||
            activeCourier->IsAngryWithPlayer() ||
            activeCourier->IsInCombat();
        if (courierUnavailable) {
            RE::TESNPC* courierBase = RE::TESForm::LookupByID<RE::TESNPC>(0x00039F83);
            if (!courierBase && courierActor) {
                courierBase = courierActor->GetActorBase();
            }
            if (courierBase) {
                courierBase->actorData.actorBaseFlags.reset(
                    RE::ACTOR_BASE_DATA::Flag::kEssential,
                    RE::ACTOR_BASE_DATA::Flag::kProtected);
                auto placedPtr = player->PlaceObjectAtMe(courierBase, false);
                if (auto* spawned = placedPtr ? placedPtr->As<RE::Actor>() : nullptr) {
                    makeCourierMortal(spawned);
                    activeCourier = spawned;
                    g_activeCourierRefId.store(spawned->GetFormID());
                    backupCourierSpawned = true;
                    WriteExecLog("SpawnCourierNote: spawned fresh mortal replacement courier " +
                        WitnessResolver::FormatFormId(spawned->GetFormID()));
                }
            }
        }
        if (activeCourier) {
            makeCourierMortal(activeCourier);
            courierActor = activeCourier;
        }

        struct CourierEvalPackageCallback : public RE::BSScript::IStackCallbackFunctor {
            RE::FormID targetCourierId{ 0x00039FB7 };
            explicit CourierEvalPackageCallback(RE::FormID cid) : targetCourierId(cid) {}
            void operator()(RE::BSScript::Variable) override {
                const RE::FormID cid = targetCourierId;
                if (auto* t = SKSE::GetTaskInterface()) {
                    t->AddTask([cid]() {
                        if (auto* c = RE::TESForm::LookupByID<RE::Actor>(cid)) {
                            c->EnableAI(true);
                            c->AllowPCDialogue(true);
                            c->EvaluatePackage(true, true);
                            auto* pkg = c->GetCurrentPackage();
                            WriteExecLog("CourierEvalPackageCallback: EvaluatePackage done, pkg=" +
                                (pkg ? WitnessResolver::FormatFormId(pkg->GetFormID()) : std::string("null")) +
                                " ai=" + (c->IsAIEnabled() ? "true" : "false"));
                        }
                    });
                }
            }
            void SetObject(const RE::BSTSmartPointer<RE::BSScript::Object>&) override {}
        };

        RE::FormID nfid = noteForm->GetFormID();
        auto* courierItemCount = RE::TESForm::LookupByID<RE::TESGlobal>(0x00039FBB);
        if (courierContainer) {
            courierContainer->AddObjectToContainer(noteForm, nullptr, 1, nullptr);
        }
        if (courierItemCount) {
            if (courierItemCount->value < 0.0f) courierItemCount->value = 0.0f;
            courierItemCount->value += 1.0f;
        }
        bool questStartedOk = false;
        if (courierQuest && !courierQuest->IsEnabled()) {
            const auto savedEventId = courierQuest->eventID;
            courierQuest->eventID = RE::QuestEvent::kNone;
            bool ensureResult = false;
            questStartedOk = courierQuest->EnsureQuestStarted(ensureResult, true);
            if (!courierQuest->IsEnabled()) {
                courierQuest->SetEnabled(true);
                if (auto* st = RE::BGSStoryTeller::GetSingleton()) {
                    st->BeginStartUpQuest(courierQuest);
                }
                questStartedOk = courierQuest->EnsureQuestStarted(ensureResult, true) || courierQuest->IsEnabled();
            }
            courierQuest->eventID = savedEventId;
        } else if (courierQuest) {
            questStartedOk = true;
        }
        // Authentic vanilla WICourier settlement marker selection:
        // Query player's current BGSLocation (and parentLoc) for LocationCenterMarker (0x0001BDF1),
        // LocationEdgeMarker (0x0001BDF2), worldLocMarker, or horseLocMarker in the same worldspace
        // at 35m..150m from the player, preferring markers out of line-of-sight.
        struct MarkerCandidate {
            RE::TESObjectREFR* ref{nullptr};
            std::string strategy;
            float distM{0.0f};
            bool outOfLos{false};
        };
        const auto pPos = player->GetPosition();
        auto* pWorld = player->GetWorldspace();
        auto* pCell = player->GetParentCell();
        std::vector<MarkerCandidate> candidates;

        auto considerMarker = [&](RE::TESObjectREFR* ref, const char* strategy) {
            if (!ref || ref->IsDisabled() || ref->IsDeleted()) return;
            if (pWorld) {
                if (ref->GetWorldspace() != pWorld) return;
            } else if (pCell) {
                if (ref->GetParentCell() != pCell) return;
            }
            const float distM = ref->GetPosition().GetDistance(pPos) / WitnessResolver::kUnitsPerMeter;
            if (distM < 35.0f || distM > 150.0f) return;
            bool losArg = false;
            const bool inLos = player->HasLineOfSight(ref, losArg);
            candidates.push_back(MarkerCandidate{ref, strategy, distM, !inLos});
        };

        auto scanLocation = [&](RE::BGSLocation* loc) {
            if (!loc) return;
            for (const auto& sr : loc->specialRefs) {
                if (!sr.type) continue;
                const RE::FormID typeId = sr.type->GetFormID();
                const char* strat = nullptr;
                if (typeId == 0x0001BDF1) {
                    strat = "location_center_marker";
                } else if (typeId == 0x0001BDF2) {
                    strat = "location_edge_marker";
                }
                if (strat && sr.refData.refID != 0) {
                    if (auto* ref = RE::TESForm::LookupByID<RE::TESObjectREFR>(sr.refData.refID)) {
                        considerMarker(ref, strat);
                    }
                }
            }
            if (auto wl = loc->worldLocMarker.get(); wl) {
                considerMarker(wl.get(), "world_loc_marker");
            }
            if (auto hl = loc->horseLocMarker.get(); hl) {
                considerMarker(hl.get(), "horse_loc_marker");
            }
        };

        if (auto* curLoc = player->GetCurrentLocation()) {
            scanLocation(curLoc);
            if (candidates.empty() && curLoc->parentLoc) {
                scanLocation(curLoc->parentLoc);
            }
        }

        RE::TESObjectREFR* spawnMarker = nullptr;
        std::string chosenMarkerStrategy;
        if (!candidates.empty()) {
            // Prefer out-of-line-of-sight markers first, then distance closest to ~55m.
            auto bestIt = std::min_element(candidates.begin(), candidates.end(),
                [](const MarkerCandidate& a, const MarkerCandidate& b) {
                    if (a.outOfLos != b.outOfLos) return a.outOfLos > b.outOfLos;
                    return std::abs(a.distM - 55.0f) < std::abs(b.distM - 55.0f);
                });
            spawnMarker = bestIt->ref;
            chosenMarkerStrategy = bestIt->strategy;
        }

        std::string courierHex;
        std::string spawnStrategy = "none";
        if (courierActor) {
            const bool alreadyNearby =
                !courierActor->IsDisabled() &&
                courierActor->GetParentCell() == player->GetParentCell() &&
                courierActor->GetPosition().GetDistance(pPos) <= (45.0f * WitnessResolver::kUnitsPerMeter);

            if (alreadyNearby) {
                courierActor->Enable(false);
                courierActor->EnableAI(true);
                courierActor->AllowPCDialogue(true);
                spawnStrategy = "already_nearby";
            } else if (spawnMarker) {
                courierActor->Enable(false);
                courierActor->EnableAI(true);
                courierActor->AllowPCDialogue(true);
                courierActor->MoveTo(spawnMarker);
                courierActor->MoveToNearestNavmesh();
                const auto cPos = courierActor->GetPosition();
                const float faceAngle = std::atan2(pPos.x - cPos.x, pPos.y - cPos.y);
                courierActor->data.angle.z = faceAngle;
                spawnStrategy = chosenMarkerStrategy;
            } else {
                // M24-1 (#454): Unmarked wilderness fallback — spawn ~100m behind player FOV
                // while disabled so the courier never pops in at 0.1m in front of the player.
                const float behindAngle = player->GetAngleZ() + 3.14159265f;
                const float distUnits = 100.0f * WitnessResolver::kUnitsPerMeter;
                RE::NiPoint3 distantPos{
                    pPos.x + std::sin(behindAngle) * distUnits,
                    pPos.y + std::cos(behindAngle) * distUnits,
                    pPos.z + 25.0f
                };
                const bool sameWorld =
                    (player->GetWorldspace() && courierActor->GetWorldspace() == player->GetWorldspace()) ||
                    (!player->GetWorldspace() && courierActor->GetParentCell() == player->GetParentCell());
                if (!sameWorld) {
                    courierActor->Disable();
                    courierActor->MoveTo(player);
                }
                courierActor->SetPosition(distantPos, true);
                courierActor->MoveToNearestNavmesh();
                const auto cPos = courierActor->GetPosition();
                const float faceAngle = std::atan2(pPos.x - cPos.x, pPos.y - cPos.y);
                courierActor->data.angle.z = faceAngle;
                courierActor->Enable(false);
                courierActor->EnableAI(true);
                courierActor->AllowPCDialogue(true);
                spawnStrategy = "wilderness_100m_out_of_fov";
            }
            courierHex = WitnessResolver::FormatFormId(courierActor->GetFormID());
        }

        if (courierQuest) {
            // M24-1 (#454): NEVER bind ALST id=2 (LocationCenterMarker) to `player` —
            // vanilla WICourier stage-0 runs `Courier.MoveTo(LocationCenterMarker)`, which
            // previously teleported the courier onto 0.1m in front of the player!
            if (spawnMarker) {
                courierQuest->ForceRefIntoAlias(2, spawnMarker);
            } else if (courierActor) {
                courierQuest->ForceRefIntoAlias(2, courierActor);
            }
            if (courierActor) {
                courierQuest->ForceRefIntoAlias(3, courierActor);     // ALST id=3: Courier (0x00039FB7)
            }
            if (courierContainer) {
                courierQuest->ForceRefIntoAlias(4, courierContainer); // ALST id=4: Container (0x00039FB9)
            }
            courierQuest->ForceRefIntoAlias(6, player);               // ALST id=6: Player (0x00000014)
        }

        bool locationAliasForced = false;
        if (courierQuest) {
            if (auto* curLoc = player->GetCurrentLocation()) {
                RE::BGSBaseAlias* locAlias = nullptr;
                for (auto* alias : courierQuest->aliases) {
                    if (alias && alias->aliasID == 1) {
                        locAlias = alias;
                        break;
                    }
                }
                if (locAlias) {
                    if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                        if (auto* policy = vm->GetObjectHandlePolicy()) {
                            auto locHandle = policy->GetHandleForObject(RE::BGSLocAlias::VMTYPEID, locAlias);
                            if (locHandle != policy->EmptyHandle()) {
                                RE::BSTSmartPointer<RE::BSScript::Object> locObj;
                                if (!vm->FindBoundObject(locHandle, "LocationAlias", locObj) || !locObj) {
                                    if (vm->CreateObject("LocationAlias", locObj) && locObj) {
                                        if (auto* bindPolicy = vm->GetObjectBindPolicy()) {
                                            bindPolicy->BindObject(locObj, locHandle);
                                        }
                                    }
                                }
                                if (locObj) {
                                    auto* args = RE::MakeFunctionArguments(std::move(curLoc));
                                    const RE::FormID activeCid = courierActor ? courierActor->GetFormID() : 0x00039FB7;
                                    RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb(
                                        new CourierEvalPackageCallback(activeCid));
                                    locationAliasForced = vm->DispatchMethodCall(
                                        locObj, "ForceLocationTo", args, cb);
                                }
                            }
                        }
                    }
                }
            }
        }
        if (courierActor) {
            courierActor->EvaluatePackage(true, true);
            // M26-4 (#536): Post-delivery walk-away monitor — once WICourierItemCount reaches 0
            // and the courier finishes dialogue, clear LocationAlias and re-evaluate package so
            // the courier turns and walks away instead of standing frozen beside the player.
            const RE::FormID watchCid = courierActor->GetFormID();
            std::thread([watchCid]() {
                for (int attempt = 0; attempt < 45; ++attempt) {
                    std::this_thread::sleep_for(std::chrono::seconds(2));
                    auto* task = SKSE::GetTaskInterface();
                    if (!task) break;
                    auto done = std::make_shared<std::atomic<bool>>(false);
                    task->AddTask([watchCid, done]() {
                        auto* itemCount = RE::TESForm::LookupByID<RE::TESGlobal>(0x00039FBB);
                        auto* c = RE::TESForm::LookupByID<RE::Actor>(watchCid);
                        if (!c || c->IsDead()) {
                            done->store(true);
                            return;
                        }
                        auto* ui = RE::UI::GetSingleton();
                        const bool inDialogue = ui && ui->IsMenuOpen(RE::DialogueMenu::MENU_NAME);
                        if (itemCount && itemCount->value <= 0.0f && !inDialogue) {
                            if (auto* q = RE::TESForm::LookupByID<RE::TESQuest>(0x00039F82)) {
                                for (auto* alias : q->aliases) {
                                    if (alias && alias->aliasID == 1) {
                                        if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                                            if (auto* pol = vm->GetObjectHandlePolicy()) {
                                                auto h = pol->GetHandleForObject(RE::BGSLocAlias::VMTYPEID, alias);
                                                RE::BSTSmartPointer<RE::BSScript::Object> obj;
                                                if (h != pol->EmptyHandle() && vm->FindBoundObject(h, "LocationAlias", obj) && obj) {
                                                    auto* emptyArgs = RE::MakeFunctionArguments();
                                                    RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> noCb;
                                                    vm->DispatchMethodCall(obj, "Clear", emptyArgs, noCb);
                                                }
                                            }
                                        }
                                        break;
                                    }
                                }
                            }
                            c->EvaluatePackage(true, true);
                            WriteExecLog("CourierDeparture: cleared LocationAlias & triggered walk-away for " +
                                WitnessResolver::FormatFormId(watchCid));
                            done->store(true);
                        }
                    });
                    std::this_thread::sleep_for(std::chrono::milliseconds(150));
                    if (done->load()) break;
                }
            }).detach();
        }

        int inCourierContainer = 0;
        if (courierContainer) {
            auto cInv = courierContainer->GetInventoryCounts([nfid](RE::TESBoundObject& obj) {
                return obj.GetFormID() == nfid;
            });
            for (const auto& kv : cInv) inCourierContainer += kv.second;
        }
        int inPlayerInventory = 0;
        auto pInv = player->GetInventoryCounts([nfid](RE::TESBoundObject& obj) {
            return obj.GetFormID() == nfid;
        });
        for (const auto& kv : pInv) inPlayerInventory += kv.second;
        const float globalCount = courierItemCount ? courierItemCount->value : -1.0f;

        std::ostringstream data;
        const float spawnDistM = courierActor
            ? (courierActor->GetPosition().GetDistance(player->GetPosition()) / WitnessResolver::kUnitsPerMeter)
            : -1.0f;
        data << "{\"courier_id\":\"" << courierHex << "\","
             << "\"backup_courier_spawned\":" << (backupCourierSpawned ? "true" : "false") << ","
             << "\"courier_mortal\":true,"
             << "\"drop_safe_model\":\"" << EscapeJsonVal(noteForm->GetModel() ? noteForm->GetModel() : "") << "\","
             << "\"courier_spawn_dist_m\":" << std::fixed << std::setprecision(1) << spawnDistM << ","
             << "\"spawn_strategy\":\"" << spawnStrategy << "\","
             << "\"spawn_marker_id\":\"" << (spawnMarker ? WitnessResolver::FormatFormId(spawnMarker->GetFormID()) : "") << "\","
             << "\"note_form_id\":\"" << WitnessResolver::FormatFormId(nfid) << "\","
             << "\"duplicated_form\":" << (duplicatedForm ? "true" : "false") << ","
             << "\"book_menu_hook_installed\":" << (g_bookMenuHookInstalled ? "true" : "false") << ","
             << "\"custom_text_registered\":true,"
             << "\"custom_text_len\":" << fullLetter.size() << ","
             << "\"in_courier_container\":" << inCourierContainer << ","
             << "\"in_player_inventory\":" << inPlayerInventory << ","
             << "\"wicourier_item_count\":" << static_cast<int>(globalCount) << ","
             << "\"location_alias_forced\":" << (locationAliasForced ? "true" : "false") << ","
             << "\"quest_found\":" << (courierQuest ? "true" : "false") << ","
             << "\"quest_enabled\":" << (courierQuest && courierQuest->IsEnabled() ? "true" : "false") << ","
             << "\"quest_started_ok\":" << (questStartedOk ? "true" : "false") << ","
             << "\"quest_running\":" << (courierQuest && courierQuest->IsRunning() ? "true" : "false") << ","
             << "\"container_found\":" << (courierContainer ? "true" : "false") << "}";

        WriteExecLog("SpawnCourierNote ok: courier=" + courierHex +
                     " strategy=" + spawnStrategy +
                     " dist_m=" + std::to_string(spawnDistM) +
                     " note=" + WitnessResolver::FormatFormId(nfid) +
                     " dup=" + (duplicatedForm ? "true" : "false") +
                     " in_courier=" + std::to_string(inCourierContainer) +
                     " in_inv=" + std::to_string(inPlayerInventory) +
                     " global_count=" + std::to_string(static_cast<int>(globalCount)) +
                     " title=" + title);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_courier_note",
            inCourierContainer > 0,
            "Dispatched vanilla WICourier (" + courierHex + ") approaching with '" + title + "'",
            data.str()
        );
    });
}

namespace {
    class ConsentMessageBoxCallback final : public RE::IMessageBoxCallback {
    public:
        ConsentMessageBoxCallback(
            std::string reqId,
            std::string npcId,
            std::string npcName,
            std::string itemFormHex,
            int amount)
            : reqId_(std::move(reqId)),
              npcId_(std::move(npcId)),
              npcName_(std::move(npcName)),
              itemFormHex_(std::move(itemFormHex)),
              amount_(amount) {}

        void operator()(std::uint8_t a_button) override {
            const bool accepted = (a_button == 0);
            if (accepted && amount_ > 0) {
                auto* player = RE::PlayerCharacter::GetSingleton();
                RE::FormID itemId = ParseHexFormId(itemFormHex_);
                auto* itemObj = itemId ? RE::TESForm::LookupByID<RE::TESBoundObject>(itemId) : nullptr;
                RE::Actor* npc = nullptr;
                RE::FormID npcFid = ParseHexFormId(npcId_);
                if (npcFid != 0) {
                    if (auto* f = RE::TESForm::LookupByID(npcFid)) {
                        npc = f->As<RE::Actor>();
                    }
                }
                if (player && itemObj) {
                    auto counts = player->GetInventoryCounts([itemObj](RE::TESBoundObject& obj) {
                        return obj.GetFormID() == itemObj->GetFormID();
                    });
                    int owned = 0;
                    if (auto it = counts.find(itemObj); it != counts.end()) {
                        owned = it->second;
                    }
                    if (owned >= amount_) {
                        player->RemoveItem(
                            itemObj,
                            amount_,
                            RE::ITEM_REMOVE_REASON::kRemove,
                            nullptr,
                            npc
                        );
                        std::string itemName = itemObj->GetName() && itemObj->GetName()[0] != '\0'
                            ? itemObj->GetName()
                            : itemFormHex_;
                        std::string hud = "Gave " + std::to_string(amount_) + " " + itemName + " to " + (npcName_.empty() ? npcId_ : npcName_);
                        RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
                        WriteExecLog("Consent ACCEPTED: transferred " + std::to_string(amount_) + "x " + itemFormHex_ + " to " + npcId_);
                        SidecarClient::GetSingleton()->SendPlayerConsentResult(reqId_, npcId_, true, itemFormHex_, amount_);
                        return;
                    } else {
                        std::string hud = "Not enough items to give (" + std::to_string(owned) + "/" + std::to_string(amount_) + ")";
                        RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
                        WriteExecLog("Consent ACCEPTED but insufficient inventory: " + std::to_string(owned) + "/" + std::to_string(amount_));
                        SidecarClient::GetSingleton()->SendPlayerConsentResult(reqId_, npcId_, false, itemFormHex_, amount_);
                        return;
                    }
                }
            }
            WriteExecLog("Consent DECLINED for req=" + reqId_);
            SidecarClient::GetSingleton()->SendPlayerConsentResult(reqId_, npcId_, false, itemFormHex_, amount_);
        }

    private:
        std::string reqId_;
        std::string npcId_;
        std::string npcName_;
        std::string itemFormHex_;
        int amount_;
    };
}

void GameCommandExecutor::ExecuteTransferCurrency(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string direction = ExtractJsonString(json, "direction");
    if (direction.empty()) direction = "npc_to_player";
    int amount = static_cast<int>(ExtractJsonNumber(json, "amount", 0.0));

    if (amount <= 0) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "transfer_currency", false, "Amount must be > 0", "{}");
        return;
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "transfer_currency", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, npcName, direction, amount]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        auto* gold = RE::TESForm::LookupByID<RE::TESBoundObject>(0x0000000F); // Gold001
        if (!player || !gold) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "transfer_currency", false, "Player or Gold001 (0x0000000F) unavailable", "{}");
            return;
        }

        RE::Actor* npc = ResolveActorStrict(npcId);
        std::string label = !npcName.empty() ? npcName : (npc && npc->GetName() ? npc->GetName() : npcId);

        if (direction.rfind("npc_to_npc:", 0) == 0) {
            std::string targetId = direction.substr(11);
            RE::Actor* targetNpc = ResolveActorStrict(targetId);
            if (!npc || !targetNpc) {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "transfer_currency", false,
                    "NPC-to-NPC gold transfer actor not found (" + npcId + " -> " + targetId + ")", "{}");
                return;
            }
            const char* rawT = targetNpc->GetName();
            std::string targetLabel = (rawT && rawT[0] != '\0') ? rawT : targetId;
            // M79-2 (journal#1163, INV-3): Enforce real NPC inventory gold balance (no infinite NPC money).
            auto npcCounts = npc->GetInventoryCounts([gold](RE::TESBoundObject& obj) {
                return obj.GetFormID() == gold->GetFormID();
            });
            int npcOwned = 0;
            if (auto it = npcCounts.find(gold); it != npcCounts.end()) npcOwned = it->second;
            if (npcOwned < amount) {
                std::string msg = label + " has insufficient gold (" + std::to_string(npcOwned) +
                                  " owned, " + std::to_string(amount) + " required)";
                WriteExecLog("TransferCurrency npc_to_npc rejected (insufficient_funds): " + msg);
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId,
                    "transfer_currency",
                    false,
                    msg,
                    "{\"reason\":\"insufficient_funds\",\"direction\":\"npc_to_npc\",\"owned\":" +
                    std::to_string(npcOwned) + ",\"required\":" + std::to_string(amount) +
                    ",\"from\":\"" + EscapeJsonVal(label) + "\",\"to\":\"" + EscapeJsonVal(targetLabel) + "\"}"
                );
                return;
            }
            npc->RemoveItem(gold, amount, RE::ITEM_REMOVE_REASON::kRemove, nullptr, targetNpc);
            std::string hud = label + " gave " + std::to_string(amount) + " Gold to " + targetLabel;
            RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
            WriteExecLog("TransferCurrency npc_to_npc ok: " + std::to_string(amount) + " " + label + " -> " + targetLabel);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "transfer_currency",
                true,
                hud,
                "{\"direction\":\"npc_to_npc\",\"amount\":" + std::to_string(amount) +
                ",\"from\":\"" + EscapeJsonVal(label) + "\",\"to\":\"" + EscapeJsonVal(targetLabel) + "\"}"
            );
            return;
        }

        if (direction == "player_to_npc") {
            auto counts = player->GetInventoryCounts([gold](RE::TESBoundObject& obj) {
                return obj.GetFormID() == gold->GetFormID();
            });
            int owned = 0;
            if (auto it = counts.find(gold); it != counts.end()) owned = it->second;
            if (owned < amount) {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId,
                    "transfer_currency",
                    false,
                    "Insufficient player gold (" + std::to_string(owned) + " < " + std::to_string(amount) + ")",
                    "{\"owned\":" + std::to_string(owned) + ",\"requested\":" + std::to_string(amount) + "}"
                );
                return;
            }
            player->RemoveItem(gold, amount, RE::ITEM_REMOVE_REASON::kRemove, nullptr, npc);
            std::string hud = "Paid " + std::to_string(amount) + " Gold to " + label;
            RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
            WriteExecLog("TransferCurrency player_to_npc ok: " + std::to_string(amount) + " -> " + label);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "transfer_currency",
                true,
                hud,
                "{\"direction\":\"player_to_npc\",\"amount\":" + std::to_string(amount) + ",\"npc_id\":\"" + EscapeJsonVal(npcId) + "\"}"
            );
            return;
        }

        // Default: npc_to_player
        player->AddObjectToContainer(gold, nullptr, amount, npc);
        std::string hud = "Received " + std::to_string(amount) + " Gold from " + label;
        RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
        WriteExecLog("TransferCurrency npc_to_player ok: " + std::to_string(amount) + " from " + label);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "transfer_currency",
            true,
            hud,
            "{\"direction\":\"npc_to_player\",\"amount\":" + std::to_string(amount) + ",\"npc_id\":\"" + EscapeJsonVal(npcId) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteRequestPlayerConsent(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string prompt = ExtractJsonString(json, "prompt");
    std::string itemFormHex = ExtractJsonString(json, "item_form_id");
    if (itemFormHex.empty()) itemFormHex = "0x0000000F";
    int amount = static_cast<int>(ExtractJsonNumber(json, "amount", 1.0));
    if (prompt.empty()) {
        prompt = (npcName.empty() ? "An NPC" : npcName) + " requests " + std::to_string(amount) + " item(s). Accept?";
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "request_player_consent", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, npcName, prompt, itemFormHex, amount]() {
        auto* msgData = RE::UIMessageDataFactory::Create<RE::MessageBoxData>();
        if (!msgData) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "request_player_consent", false, "UIMessageDataFactory::Create<MessageBoxData> returned null", "{}");
            return;
        }

        msgData->bodyText = prompt.c_str();
        msgData->buttonText.push_back(RE::BSString("Accept"));
        msgData->buttonText.push_back(RE::BSString("Decline"));
        msgData->cancelButtonIndex = 1;
        msgData->isCancellable = true;
        msgData->useHtml = false;
        msgData->verticalButtons = false;
        msgData->callback = RE::make_smart<ConsentMessageBoxCallback>(
            reqId, npcId, npcName, itemFormHex, amount);

        RE::MessageBoxMenu::QueueMessage(msgData);
        const std::uint32_t qSize = RE::MessageBoxMenu::GetQueueSize();

        WriteExecLog("RequestPlayerConsent modal queued: queue_size=" + std::to_string(qSize) + " prompt=" + prompt);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "request_player_consent",
            true,
            "Queued native MessageBoxMenu consent dialog",
            "{\"queue_size\":" + std::to_string(qSize) + ",\"item_form_id\":\"" + EscapeJsonVal(itemFormHex) + "\",\"amount\":" + std::to_string(amount) + "}"
        );
    });
}

void GameCommandExecutor::ExecuteLookAt(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string targetActorId = ExtractJsonString(json, "target_actor_id");
    float angleOffsetDeg = static_cast<float>(ExtractJsonNumber(json, "angle_offset_deg", 0.0));

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "look_at", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, targetActorId, angleOffsetDeg]() {
        RE::FormID npcFid = ParseHexFormId(npcId);
        auto* npcForm = npcFid ? RE::TESForm::LookupByID(npcFid) : nullptr;
        auto* npc = npcForm ? npcForm->As<RE::Actor>() : nullptr;
        if (!npc) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "look_at", false, "NPC actor not found: " + npcId, "{}");
            return;
        }

        float newYaw = npc->GetAngleZ();
        if (!targetActorId.empty()) {
            if (auto* target = ResolveActorByIdOrPlayer(targetActorId)) {
                const auto npcPos = npc->GetPosition();
                const auto tgtPos = target->GetPosition();
                const float dx = tgtPos.x - npcPos.x;
                const float dy = tgtPos.y - npcPos.y;
                if (dx * dx + dy * dy > 1.0f) {
                    newYaw = std::atan2(dx, dy);
                }
            }
        } else {
            newYaw += angleOffsetDeg * (3.14159265f / 180.0f);
        }

        npc->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, newYaw });
        std::ostringstream data;
        data << "{\"npc_id\":\"" << EscapeJsonVal(npcId) << "\",\"yaw_rad\":" << newYaw << "}";
        WriteExecLog("LookAt ok: npc=" + npcId + " yaw_rad=" + std::to_string(newYaw));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "look_at",
            true,
            "Turned " + npcId + " to yaw " + std::to_string(newYaw) + " rad",
            data.str()
        );
    });
}

namespace {
    class AiCostMenuCallback : public RE::IMessageBoxCallback {
    public:
        AiCostMenuCallback(std::vector<std::string> models, uint64_t nextBanterSecs)
            : models_(std::move(models)), nextBanterSecs_(nextBanterSecs) {}

        void operator()(std::uint8_t a_button) override {
            if (a_button < models_.size()) {
                const auto& chosen = models_[a_button];
                WriteExecLog("AiCostMenu: player selected model " + chosen);
                SidecarClient::GetSingleton()->SendSetLlmModel(chosen);
                std::string hud = "Skyrim AI: Switching model to " + chosen;
                RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
            } else if (a_button == models_.size()) {
                WriteExecLog("AiCostMenu: cycling banter interval to " + std::to_string(nextBanterSecs_) + "s");
                SidecarClient::GetSingleton()->SendSetBanterInterval(nextBanterSecs_);
            } else {
                WriteExecLog("AiCostMenu: closed without model change");
            }
        }

    private:
        std::vector<std::string> models_;
        uint64_t nextBanterSecs_;
    };
}

void GameCommandExecutor::ExecuteShowAiCostMenu(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string activeModel = ExtractJsonString(json, "active_model");
    if (activeModel.empty()) activeModel = "gpt-4o-mini";
    long long promptTokens = static_cast<long long>(ExtractJsonNumber(json, "prompt_tokens", 0.0));
    long long completionTokens = static_cast<long long>(ExtractJsonNumber(json, "completion_tokens", 0.0));
    long long totalTokens = static_cast<long long>(ExtractJsonNumber(json, "total_tokens", 0.0));
    double estimatedUsd = ExtractJsonNumber(json, "estimated_usd", 0.0);
    long long callsCount = static_cast<long long>(ExtractJsonNumber(json, "calls_count", 0.0));
    uint64_t banterSecs = static_cast<uint64_t>(ExtractJsonNumber(json, "banter_cooldown_secs", 60.0));

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "show_ai_cost_menu", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, activeModel, promptTokens, completionTokens, totalTokens, estimatedUsd, callsCount, banterSecs]() {
        auto* msgData = RE::UIMessageDataFactory::Create<RE::MessageBoxData>();
        if (!msgData) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "show_ai_cost_menu", false, "UIMessageDataFactory::Create<MessageBoxData> returned null", "{}");
            return;
        }

        uint64_t nextBanter = 60;
        if (banterSecs == 0) nextBanter = 30;
        else if (banterSecs <= 30) nextBanter = 60;
        else if (banterSecs <= 60) nextBanter = 120;
        else nextBanter = 0;

        std::string curBanterLabel = (banterSecs == 0) ? "OFF" : (std::to_string(banterSecs) + "s");
        std::string nextBanterLabel = (nextBanter == 0) ? "OFF" : (std::to_string(nextBanter) + "s");

        std::ostringstream body;
        body << "Skyrim AI Cost Control, Model & Social Settings\n"
             << "Active Model: " << activeModel << "\n"
             << "NPC Radiant Banter: " << curBanterLabel << " (5-NPC Active Pool)\n"
             << "Calls: " << callsCount
             << " | Tokens: " << totalTokens
             << " (in " << promptTokens << " / out " << completionTokens << ")\n"
             << "Estimated Session Cost: $" << std::fixed << std::setprecision(4) << estimatedUsd << " USD\n\n"
             << "Select an OpenAI model or cycle NPC banter cadence:";

        std::vector<std::string> selectable = { "gpt-4o-mini", "gpt-4.1-mini", "gpt-4o" };
        msgData->bodyText = body.str().c_str();
        for (const auto& m : selectable) {
            std::string btn = (m == activeModel) ? ("* " + m) : m;
            msgData->buttonText.push_back(RE::BSString(btn.c_str()));
        }
        std::string banterBtn = "NPC Banter: " + curBanterLabel + " -> " + nextBanterLabel;
        msgData->buttonText.push_back(RE::BSString(banterBtn.c_str()));
        msgData->buttonText.push_back(RE::BSString("Close"));
        msgData->cancelButtonIndex = static_cast<std::int8_t>(selectable.size() + 1);
        msgData->isCancellable = true;
        msgData->useHtml = false;
        msgData->verticalButtons = true;
        msgData->callback = RE::make_smart<AiCostMenuCallback>(selectable, nextBanter);

        RE::MessageBoxMenu::QueueMessage(msgData);
        const std::uint32_t qSize = RE::MessageBoxMenu::GetQueueSize();

        WriteExecLog("ShowAiCostMenu modal queued: active=" + activeModel + " queue_size=" + std::to_string(qSize));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "show_ai_cost_menu",
            true,
            "Queued native MessageBoxMenu AI Cost Control dialog",
            "{\"active_model\":\"" + EscapeJsonVal(activeModel) + "\",\"queue_size\":" + std::to_string(qSize) + "}"
        );
    });
}

namespace {
    RE::FormID ParseActorFormIdSafe(const std::string& raw) {
        if (raw.empty()) return 0;
        try {
            return static_cast<RE::FormID>(std::stoul(raw, nullptr, 16));
        } catch (...) {
            return 0;
        }
    }
}

void GameCommandExecutor::ExecuteNpcSpeak(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string listenerNpcId = ExtractJsonString(json, "listener_npc_id");
    std::string text = ExtractJsonString(json, "text");
    std::string audioPath = ExtractJsonString(json, "audio_path");
    if (text.empty() && audioPath.empty()) {
        return;
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        return;
    }

    taskIfc->AddTask([reqId, npcId, listenerNpcId, text, audioPath]() {
        const RE::FormID formId = ParseActorFormIdSafe(npcId);
        const RE::FormID listenerFormId = listenerNpcId.empty() ? 0 : ParseActorFormIdSafe(listenerNpcId);
        bool audioPlayed = false;
        if (!audioPath.empty()) {
            audioPlayed = SpatialAudioPlayer::GetSingleton()->PlayWavForActor(formId, audioPath, true, true, text, listenerFormId, reqId);
        } else if (!text.empty()) {
            RE::SendHUDMessage::ShowHUDMessage(text.c_str());
        }
        WriteExecLog("NpcSpeak ok: npc=" + npcId + " audio=" + audioPath + " played=" + (audioPlayed ? "true" : "false"));
        if (!reqId.empty()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "npc_speak",
                true,
                text,
                "{\"npc_id\":\"" + EscapeJsonVal(npcId) + "\",\"audio_played\":" + (audioPlayed ? "true" : "false") + ",\"spatial_3d\":true}"
            );
        }
    });
}

void GameCommandExecutor::ExecuteNpcSpeakAmbient(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string listenerNpcId = ExtractJsonString(json, "listener_npc_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string text = ExtractJsonString(json, "text");
    std::string audioPath = ExtractJsonString(json, "audio_path");
    if (text.empty()) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "npc_speak_ambient", false, "Empty ambient speech text", "{}");
        return;
    }
    if (npcName.empty()) npcName = npcId;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "npc_speak_ambient", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, listenerNpcId, npcName, text, audioPath]() {
        const RE::FormID formId = ParseActorFormIdSafe(npcId);
        const RE::FormID listenerFormId = listenerNpcId.empty() ? 0 : ParseActorFormIdSafe(listenerNpcId);
        bool audioPlayed = false;
        if (!audioPath.empty()) {
            audioPlayed = SpatialAudioPlayer::GetSingleton()->PlayWavForActor(formId, audioPath, true, false, text, listenerFormId, reqId);
        } else {
            std::string line = npcName + " (mutters): " + text;
            RE::SendHUDMessage::ShowHUDMessage(line.c_str());
        }
        std::string line = npcName + " (mutters): " + text;
        WriteExecLog("NpcSpeakAmbient ok: " + line + " audio=" + audioPath + " played=" + (audioPlayed ? "true" : "false"));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "npc_speak_ambient",
            true,
            line,
            "{\"npc_id\":\"" + EscapeJsonVal(npcId) + "\",\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"spatial_3d\":true,\"audio_played\":" + (audioPlayed ? "true" : "false") + "}"
        );
    });
}

namespace {
    std::string MapSettlementToCocCell(const std::string& rawLoc) {
        std::string loc = rawLoc;
        for (auto& ch : loc) {
            ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
        }
        if (loc == "whiterun") return "WhiterunOrigin";
        if (loc == "riften") return "RiftenOrigin";
        if (loc == "riverwood") return "Riverwood";
        if (loc == "solitude") return "SolitudeOrigin";
        if (loc == "windhelm") return "WindhelmOrigin";
        if (loc == "markarth") return "MarkarthOrigin";
        if (loc == "falkreath") return "FalkreathExterior01";
        if (loc == "dawnstar") return "DawnstarExterior01";
        if (loc == "morthal") return "MorthalExterior01";
        if (loc == "winterhold") return "WinterholdExterior01";
        if (loc == "ivarstead") return "IvarsteadExterior01";
        if (loc == "rorikstead") return "RoriksteadExterior01";
        if (loc == "dragon_bridge") return "DragonBridgeExterior01";
        if (loc == "helgen") return "HelgenExterior";
        return rawLoc;
    }

    void RunConsoleScriptOnPlayer(RE::PlayerCharacter* player, const std::string& cmd) {
        if (!player || cmd.empty()) return;
        if (auto* factory = RE::IFormFactory::GetConcreteFormFactoryByType<RE::Script>()) {
            if (auto* script = factory->Create()) {
                script->SetCommand(cmd);
                script->CompileAndRun(player);
                delete script;
            }
        }
    }
}

void GameCommandExecutor::ExecuteTeleportToLocation(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string locId = ExtractJsonString(json, "location_id");
    if (locId.empty()) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "teleport_to_location", false, "Empty location_id", "{}");
        return;
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "teleport_to_location", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, locId]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "teleport_to_location", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        std::string cellName = MapSettlementToCocCell(locId);
        WriteExecLog("TeleportToLocation: CenterOnCell(" + cellName + ") for location_id=" + locId);
        bool ok = player->CenterOnCell(cellName.c_str());
        if (!ok) {
            RunConsoleScriptOnPlayer(player, "coc " + cellName);
            ok = true;
        }
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "teleport_to_location",
            ok,
            "Teleported player to " + cellName + " (" + locId + ")",
            "{\"location_id\":\"" + EscapeJsonVal(locId) + "\",\"cell\":\"" + EscapeJsonVal(cellName) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteMoveNpcToPlayer(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    float distMeters = static_cast<float>(ExtractJsonNumber(json, "distance_meters", 3.0));
    if (distMeters < 1.0f) distMeters = 1.0f;
    if (distMeters > 15.0f) distMeters = 15.0f;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "move_npc_to_player", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, distMeters]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "move_npc_to_player", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        RE::FormID fid = ParseHexFormId(npcId);
        auto* form = fid ? RE::TESForm::LookupByID(fid) : nullptr;
        auto* npc = form ? form->As<RE::Actor>() : nullptr;
        if (!npc) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "move_npc_to_player", false, "NPC actor not found: " + npcId, "{}");
            return;
        }
        npc->MoveTo(player);
        const auto pPos = player->GetPosition();
        const float yaw = player->GetAngleZ();
        const float offsetUnits = distMeters * WitnessResolver::kUnitsPerMeter;
        RE::NiPoint3 targetPos{
            pPos.x + std::sin(yaw) * offsetUnits,
            pPos.y + std::cos(yaw) * offsetUnits,
            pPos.z
        };
        npc->SetPosition(targetPos, true);
        const char* rawName = npc->GetName();
        std::string npcName = (rawName && rawName[0] != '\0') ? rawName : npcId;
        WriteExecLog("MoveNpcToPlayer ok: " + npcName + " (" + npcId + ") -> " + std::to_string(distMeters) + "m");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "move_npc_to_player",
            true,
            "Moved " + npcName + " in front of player",
            "{\"npc_id\":\"" + EscapeJsonVal(npcId) + "\",\"npc_name\":\"" + EscapeJsonVal(npcName) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteApproachActor(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string targetId = ExtractJsonString(json, "target_actor_id");
    std::string pace = ExtractJsonString(json, "pace");
    float walkSpeed = static_cast<float>(ExtractJsonNumber(json, "walk_speed", 0.85));
    if (pace == "walk") {
        walkSpeed = 0.75f;
    } else if (pace == "run" || pace == "sprint") {
        walkSpeed = 1.0f;
    }
    float stopDistMeters = static_cast<float>(ExtractJsonNumber(json, "stop_distance_m", 1.8));
    if (walkSpeed < 0.25f) walkSpeed = 0.25f;
    if (walkSpeed > 1.0f) walkSpeed = 1.0f;
    if (stopDistMeters < 1.2f) stopDistMeters = 1.2f;
    if (stopDistMeters > 8.0f) stopDistMeters = 8.0f;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "approach_actor", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, targetId, pace, walkSpeed, stopDistMeters]() {
        RE::Actor* npc = ResolveActorStrict(npcId);
        RE::Actor* target = ResolveActorStrict(targetId);

        if (!npc || !target) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_actor", false,
                "Actor not found (npc=" + npcId + ", target=" + targetId + ")", "{}");
            return;
        }
        if (npc->IsDead() || target->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_actor", false, "Cannot approach dead actor", "{}");
            return;
        }
        // M70-2 (journal#1199): Strict physical reachability gate before PathToReference.
        // Interior: must share exact same interior cell. Exterior: same worldspace & <= 30.0m.
        {
            auto* npcCell = npc->GetParentCell();
            auto* tgtCell = target->GetParentCell();
            const float distMeters = npc->GetPosition().GetDistance(target->GetPosition()) / 70.0f;
            if (!npcCell || !tgtCell) {
                WriteExecLog("ApproachActor UNREACHABLE (cell_unloaded): " + npcId + " -> " + targetId);
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "approach_actor", false, "target_unreachable:cell_unloaded",
                    "{\"reachable\":false,\"reason\":\"cell_unloaded\"}");
                return;
            }
            if (npcCell->IsInteriorCell() || tgtCell->IsInteriorCell()) {
                if (npcCell != tgtCell) {
                    WriteExecLog("ApproachActor UNREACHABLE (different_cell): " + npcId + " -> " + targetId);
                    SidecarClient::GetSingleton()->SendCommandAck(
                        reqId, "approach_actor", false, "target_unreachable:different_cell",
                        "{\"reachable\":false,\"reason\":\"different_cell\"}");
                    return;
                }
            } else {
                if (npc->GetWorldspace() != target->GetWorldspace()) {
                    WriteExecLog("ApproachActor UNREACHABLE (different_worldspace): " + npcId + " -> " + targetId);
                    SidecarClient::GetSingleton()->SendCommandAck(
                        reqId, "approach_actor", false, "target_unreachable:different_worldspace",
                        "{\"reachable\":false,\"reason\":\"different_worldspace\"}");
                    return;
                }
                if (distMeters > 30.0f) {
                    WriteExecLog("ApproachActor UNREACHABLE (out_of_range=" + std::to_string(distMeters) + "m): " + npcId + " -> " + targetId);
                    SidecarClient::GetSingleton()->SendCommandAck(
                        reqId, "approach_actor", false, "target_unreachable:out_of_range",
                        "{\"reachable\":false,\"reason\":\"out_of_range\",\"distance_m\":" + std::to_string(distMeters) + "}");
                    return;
                }
            }
        }
        // Never yank an NPC away mid-speech OR mid-ActionGraph-walk for background banter (`req_banter_app_*`),
        // but DO allow player-triggered ActionGraph walks (`req_ag_app_*`) by releasing movement lock!
        const bool isBanterApproach = (reqId.rfind("req_banter_app_", 0) == 0);
        if (isBanterApproach &&
            (SpatialAudioPlayer::GetSingleton()->IsActorSpeaking(npc->GetFormID()) ||
             SpatialAudioPlayer::GetSingleton()->IsActorSpeaking(target->GetFormID()) ||
             SpatialAudioPlayer::GetSingleton()->IsActorWalkingToGoal(npc->GetFormID()) ||
             SpatialAudioPlayer::GetSingleton()->IsActorWalkingToGoal(target->GetFormID()) ||
             VanillaAiInterceptor::GetSingleton()->IsLeased(npc->GetFormID()) ||
             VanillaAiInterceptor::GetSingleton()->IsLeased(target->GetFormID()))) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_actor", false, "Actor is currently speaking, walking, or leased by ActionGraph", "{\"reason\":\"actor_busy\"}");
            return;
        }
        if (!isBanterApproach) {
            SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npc->GetFormID(), true);
        }
        {
            auto& rt = npc->GetActorRuntimeData();
            rt.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
            if (auto* proc = rt.currentProcess) {
                proc->StopCurrentIdle(npc, true);
            }
        }

        const char* rawNpcName = npc->GetName();
        const char* rawTargetName = target->GetName();
        std::string npcName = (rawNpcName && rawNpcName[0] != '\0') ? rawNpcName : npcId;
        std::string targetName = (rawTargetName && rawTargetName[0] != '\0') ? rawTargetName : targetId;

        const bool sameCell = (npc->GetParentCell() != nullptr && npc->GetParentCell() == target->GetParentCell());
        const bool sameWorld = sameCell ||
            (npc->GetWorldspace() != nullptr && npc->GetWorldspace() == target->GetWorldspace());

        if (!sameWorld) {
            SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npc->GetFormID(), false);
            WriteExecLog("ApproachActor failed (no teleport): " + npcName + " -> " + targetName + " (sameWorld=false)");
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "approach_actor",
                false,
                npcName + " could not path to " + targetName + " without teleport",
                "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"target_name\":\"" + EscapeJsonVal(targetName) + "\",\"reason\":\"cannot_path_without_teleport\"}"
            );
            return;
        }

        const RE::FormID npcFid = npc->GetFormID();
        const RE::FormID targetFid = target->GetFormID();

        // Already-close fast-path: if the walker is already standing within arrival distance of the target
        // in the same cell, NEVER spawn an XMarker or dispatch PathToReference (which would immediately
        // race the 500ms arrival monitor and delete the XMarker mid-path!).
        {
            const bool npcSeatedNow =
                (npc->AsActorState() && npc->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
            const auto aPosNow = npc->GetPosition();
            const auto bPosNow = target->GetPosition();
            const float dxNow = bPosNow.x - aPosNow.x;
            const float dyNow = bPosNow.y - aPosNow.y;
            const float distNowM = std::sqrt(dxNow * dxNow + dyNow * dyNow) / WitnessResolver::kUnitsPerMeter;
            const float dzNowM = std::abs(bPosNow.z - aPosNow.z) / WitnessResolver::kUnitsPerMeter;
            const float fastThreshold = stopDistMeters + 0.55f;
            if (sameCell && !npcSeatedNow && distNowM <= fastThreshold && dzNowM <= 1.8f) {
                VanillaAiInterceptor::GetSingleton()->AcquireLease(npcFid, 95, "approach_actor");
                {
                    VanillaAiInterceptor::ScopedBypass bypass;
                    npc->EndInterruptPackage(true);
                    npc->StopMoving(0.0f);
                    npc->NotifyAnimationGraph("IdleStop");
                    npc->InitiateDoNothingPackage();
                }
                if (dxNow * dxNow + dyNow * dyNow > 1.0f) {
                    npc->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(dxNow, dyNow) });
                    const bool targetSeatedNow =
                        (target->AsActorState() && target->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
                    if (targetFid != 0x14 && !target->IsPlayerRef() && !targetSeatedNow) {
                        target->StopMoving(0.0f);
                        target->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(-dxNow, -dyNow) });
                    }
                }
                SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npcFid, false);
                if (reqId.rfind("req_ag_", 0) != 0) {
                    VanillaAiInterceptor::GetSingleton()->ReleaseLease(npcFid, true);
                }
                WriteExecLog("ApproachActor fast-path (already within range): " + npcName + " -> " + targetName +
                    " dist=" + std::to_string(distNowM) + "m threshold=" + std::to_string(fastThreshold) + "m");
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId,
                    "approach_actor",
                    true,
                    npcName + " already beside " + targetName,
                    "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"target_name\":\"" + EscapeJsonVal(targetName) +
                    "\",\"pace\":\"" + EscapeJsonVal(pace) + "\",\"distance_m\":" + std::to_string(distNowM) +
                    ",\"mode\":\"already_close\",\"arrived\":true}"
                );
                return;
            }
        }
        // Acquire exclusive AI lease on BOTH the walker and the target NPC (when not player) so
        // Skyrim's vanilla Sandbox / Door-Exit patrol packages cannot hijack the walker OR make
        // the target walk out the cell door mid-approach (journal#1050).
        VanillaAiInterceptor::GetSingleton()->AcquireLease(npcFid, 95, "approach_actor");
        if (targetFid != 0x14 && !target->IsPlayerRef()) {
            VanillaAiInterceptor::GetSingleton()->AcquireLease(targetFid, 90, "approach_target");
            // Immediately pause a patrolling/walking target NPC so they cannot walk out a cell door
            // mid-approach before the walker reaches them (released cleanly in finishApproach).
            if (!target->IsInCombat() && !target->GetOccupiedFurniture().get()) {
                target->StopMoving(0.0f);
                VanillaAiInterceptor::ScopedBypass bypass;
                target->InitiateDoNothingPackage();
            }
        }

        // Exit furniture if the walking NPC is currently sitting or using a workbench (e.g. Balgruuf on throne / Farengar at Enchanter).
        // Verified via SkyrimSE.exe 1.7.104.0 disassembly (journal#1064): InitiateDoNothingPackage and InitiateGetUpPackage
        // share the same `runOncePackage` slot, and `IdleForceDefaultState` snaps sitState=0 without detaching occupiedFurniture!
        // Therefore, invoke ONLY InitiateGetUpPackage() and poll until occupiedFurniture is actually cleared.
        const bool npcInFurniture =
            (npc->AsActorState() && npc->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
        if (npcInFurniture) {
            WriteExecLog("ApproachActor: requesting clean furniture exit via InitiateGetUpPackage for " + npcName +
                " (sitState=" + std::to_string(npc->AsActorState() ? static_cast<int>(npc->AsActorState()->GetSitSleepState()) : -1) + ")");
            VanillaAiInterceptor::ScopedBypass bypass;
            npc->InitiateGetUpPackage();
        }

        auto dispatchPath = [reqId, npcFid, targetFid, npcName, targetName, pace, walkSpeed, stopDistMeters]() {
            auto* a = RE::TESForm::LookupByID<RE::Actor>(npcFid);
            auto* b = RE::TESForm::LookupByID<RE::Actor>(targetFid);
            if (!a || !b || a->IsDead() || b->IsDead()) {
                SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npcFid, false);
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "approach_actor", false, "Actor disappeared or died before walk", "{}");
                return;
            }
            {
                auto& rt = a->GetActorRuntimeData();
                rt.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                rt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
                if (auto* proc = rt.currentProcess) {
                    proc->StopCurrentIdle(a, true);
                }
            }
            // Keep `kDoNothing` (pkgType=27) on top of the actor's already-running vanilla `currentPackage`
            // (e.g. BalgruufSitOnThrone pkgType=18) so vanilla furniture/sandbox packages cannot yank the
            // actor back onto the throne.
            {
                VanillaAiInterceptor::ScopedBypass bypass;
                a->InitiateDoNothingPackage();
            }

            // Always spawn a temporary XMarker on the navmesh in front of target (2.4m in front of
            // seated target's facing, or 1.95m from standing target toward walker) so PathToReference
            // decelerates cleanly to ~2.0m and NEVER marches into the target's collision capsule!
            RE::FormID markerFid = 0;
            RE::TESObjectREFR* pathGoal = b;
            const bool targetInFurniture =
                static_cast<bool>(b->GetOccupiedFurniture().get()) ||
                (b->AsActorState() && b->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
            if (auto* xmarkerForm = RE::TESForm::LookupByID(0x0000003B)) {
                auto markerPtr = b->PlaceObjectAtMe(xmarkerForm->As<RE::TESBoundObject>(), false);
                if (markerPtr) {
                    const auto aPos = a->GetPosition();
                    const auto bPos = b->GetPosition();
                    RE::NiPoint3 goalPos = bPos;
                    if (targetInFurniture) {
                        const float yaw = b->GetAngleZ();
                        const float offsetUnits = 2.4f * WitnessResolver::kUnitsPerMeter;
                        goalPos = RE::NiPoint3{
                            bPos.x + std::sin(yaw) * offsetUnits,
                            bPos.y + std::cos(yaw) * offsetUnits,
                            aPos.z
                        };
                    } else {
                        const float dxToA = aPos.x - bPos.x;
                        const float dyToA = aPos.y - bPos.y;
                        const float len = std::sqrt(dxToA * dxToA + dyToA * dyToA);
                        const float offsetUnits = (std::max)(1.85f, stopDistMeters) * WitnessResolver::kUnitsPerMeter;
                        if (len > 1.0f) {
                            goalPos = RE::NiPoint3{
                                bPos.x + (dxToA / len) * offsetUnits,
                                bPos.y + (dyToA / len) * offsetUnits,
                                bPos.z
                            };
                        } else {
                            const float yaw = b->GetAngleZ();
                            goalPos = RE::NiPoint3{
                                bPos.x + std::sin(yaw) * offsetUnits,
                                bPos.y + std::cos(yaw) * offsetUnits,
                                bPos.z
                            };
                        }
                    }
                    markerPtr->SetPosition(goalPos);
                    markerPtr->MoveToNearestNavmesh();
                    const auto mPos = markerPtr->GetPosition();
                    const float mDistB = std::sqrt(
                        (mPos.x - bPos.x) * (mPos.x - bPos.x) +
                        (mPos.y - bPos.y) * (mPos.y - bPos.y)) / WitnessResolver::kUnitsPerMeter;
                    // Guard against navmesh snapping marker too far (>3.8m) or right on top of target (<0.8m)
                    if (mDistB >= 0.8f && mDistB <= 3.8f) {
                        markerFid = markerPtr->GetFormID();
                        pathGoal = markerPtr.get();
                        WriteExecLog("ApproachActor: placed stop navmesh marker id=" +
                            std::to_string(markerFid) +
                            " target=" + targetName +
                            (targetInFurniture ? " (seated)" : " (standing)") +
                            " mDistB=" + std::to_string(mDistB) + "m");
                    } else {
                        markerPtr->Disable();
                        markerPtr->SetDelete(true);
                    }
                }
            }

            auto completed = std::make_shared<std::atomic<bool>>(false);
            {
                static std::mutex g_activeApproachMutex;
                static std::unordered_map<RE::FormID, std::shared_ptr<std::atomic<bool>>> g_activeApproachTokens;
                std::lock_guard<std::mutex> lock(g_activeApproachMutex);
                if (auto it = g_activeApproachTokens.find(npcFid); it != g_activeApproachTokens.end() && it->second) {
                    it->second->store(true);
                }
                g_activeApproachTokens[npcFid] = completed;
            }

            auto finishApproach = [reqId, npcFid, targetFid, markerFid, npcName, targetName, pace, stopDistMeters, completed](bool pathRet) {
                if (completed->exchange(true)) {
                    return;
                }
                auto* a = RE::TESForm::LookupByID<RE::Actor>(npcFid);
                auto* b = RE::TESForm::LookupByID<RE::Actor>(targetFid);
                auto* m = markerFid ? RE::TESForm::LookupByID<RE::TESObjectREFR>(markerFid) : nullptr;
                float distMeters = 999.0f;
                float dzMeters = 999.0f;
                const bool tgtSeated = b && (static_cast<bool>(b->GetOccupiedFurniture().get()) ||
                    (b->AsActorState() && b->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal));
                const float arrivalThreshold = tgtSeated
                    ? (std::max)(stopDistMeters + 0.55f, 3.4f)
                    : (std::max)(stopDistMeters + 0.9f, 2.9f);
                if (a && b && !a->IsDead() && !b->IsDead()) {
                    const auto aPos = a->GetPosition();
                    const auto bPos = b->GetPosition();
                    const float dx = bPos.x - aPos.x;
                    const float dy = bPos.y - aPos.y;
                    distMeters = std::sqrt(dx * dx + dy * dy) / WitnessResolver::kUnitsPerMeter;
                    dzMeters = std::abs(bPos.z - aPos.z) / WitnessResolver::kUnitsPerMeter;
                    if (distMeters <= arrivalThreshold && dzMeters <= 1.8f && (dx * dx + dy * dy) > 1.0f) {
                        // Cancel active PathToReference interrupt package (pkg_type=36) immediately so
                        // MovementControllerNPC stops driving the walker into the listener during speech!
                        const bool aSeated = (a->AsActorState() && a->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
                        if (!a->IsInCombat() && !aSeated) {
                            VanillaAiInterceptor::ScopedBypass bypass;
                            a->EndInterruptPackage(true);
                            a->StopMoving(0.0f);
                            a->NotifyAnimationGraph("IdleStop");
                            a->InitiateDoNothingPackage();
                            // NEVER call EvaluatePackage() here: that re-evaluates vanilla AI (e.g. BalgruufSitOnThrone)
                            // and sends the actor marching right past the listener!
                        } else {
                            a->StopMoving(0.0f);
                        }
                        if (!aSeated) {
                            a->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(dx, dy) });
                        }
                        const bool bSeated = (b->AsActorState() && b->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
                        if (!bSeated) {
                            b->StopMoving(0.0f);
                            b->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(-dx, -dy) });
                        }
                    }
                }
                if (m && markerFid != 0) {
                    // Defer XMarker deletion by 3s so any still-unwinding MovementAgentPathFollower
                    // never dereferences a deleted TESObjectREFR on the same frame.
                    std::thread([markerFid]() {
                        std::this_thread::sleep_for(std::chrono::seconds(3));
                        if (auto* ti = SKSE::GetTaskInterface()) {
                            ti->AddTask([markerFid]() {
                                if (auto* mLater = RE::TESForm::LookupByID<RE::TESObjectREFR>(markerFid)) {
                                    mLater->Disable();
                                    mLater->SetDelete(true);
                                }
                            });
                        }
                    }).detach();
                }
                const bool arrived = (distMeters <= arrivalThreshold && dzMeters <= 1.8f);
                const bool isAgWalk = (reqId.rfind("req_ag_", 0) == 0);
                if (arrived && isAgWalk && a && !a->IsDead()) {
                    auto& rt = a->GetActorRuntimeData();
                    // Hold movement without kHeadingFixed (kHeadingFixed while residual locomotion
                    // settles causes actors to march in a straight line into walls).
                    rt.boolFlags.set(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                    rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                    SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npcFid, false);
                    std::thread([npcFid]() {
                        std::this_thread::sleep_for(std::chrono::seconds(20));
                        if (auto* ti = SKSE::GetTaskInterface()) {
                            ti->AddTask([npcFid]() {
                                auto* sp = SpatialAudioPlayer::GetSingleton();
                                if (sp->IsActorSpeaking(npcFid) || sp->IsActorWalkingToGoal(npcFid)) {
                                    return;
                                }
                                if (auto* act = RE::TESForm::LookupByID<RE::Actor>(npcFid); act && !act->IsDead()) {
                                    auto& rt2 = act->GetActorRuntimeData();
                                    rt2.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                                    rt2.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                                    rt2.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
                                    if (!VanillaAiInterceptor::GetSingleton()->IsLeased(npcFid)) {
                                        VanillaAiInterceptor::ScopedBypass bypass;
                                        act->EndInterruptPackage(true);
                                        if (!act->IsInCombat()) {
                                            act->EvaluatePackage(false, false);
                                        }
                                    }
                                }
                            });
                        }
                    }).detach();
                } else {
                    if (a && !a->IsDead() && !isAgWalk) {
                        VanillaAiInterceptor::GetSingleton()->ReleaseLease(npcFid, true);
                    }
                    SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npcFid, false);
                }
                if (targetFid != 0x14) {
                    if (arrived && isAgWalk) {
                        // Keep target NPC leased & standing in place across ApproachActor -> TalkToNpc -> child handoff
                        // so vanilla patrol/door packages cannot walk the target out of the cell before dialogue/handoff (journal#1064)!
                        VanillaAiInterceptor::GetSingleton()->AcquireLease(targetFid, 60, "approach_target_hold");
                        if (b && !b->IsDead() && !b->IsInCombat() && !b->GetOccupiedFurniture().get()) {
                            auto& brt = b->GetActorRuntimeData();
                            brt.boolFlags.set(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                            brt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                        }
                        std::thread([targetFid]() {
                            std::this_thread::sleep_for(std::chrono::seconds(20));
                            if (auto* ti = SKSE::GetTaskInterface()) {
                                ti->AddTask([targetFid]() {
                                    auto* sp = SpatialAudioPlayer::GetSingleton();
                                    if (sp->IsActorSpeaking(targetFid) || sp->IsActorWalkingToGoal(targetFid)) {
                                        return;
                                    }
                                    if (auto* tgtAct = RE::TESForm::LookupByID<RE::Actor>(targetFid); tgtAct && !tgtAct->IsDead()) {
                                        auto& trt = tgtAct->GetActorRuntimeData();
                                        trt.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
                                        trt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
                                        trt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
                                    }
                                });
                            }
                        }).detach();
                    } else {
                        VanillaAiInterceptor::GetSingleton()->ReleaseLease(targetFid, true);
                    }
                }
                const int sitState = (a && a->AsActorState())
                    ? static_cast<int>(a->AsActorState()->GetSitSleepState())
                    : -1;
                const bool hasFurn = a && static_cast<bool>(a->GetOccupiedFurniture().get());
                const auto* curPkg = a ? a->GetCurrentPackage() : nullptr;
                const int pkgType = curPkg ? static_cast<int>(curPkg->packData.packType.get()) : -1;
                WriteExecLog("ApproachActorCallback finished: " + npcName + " -> " + targetName +
                    " arrived=" + (arrived ? "true" : "false") +
                    " pathRet=" + (pathRet ? "true" : "false") +
                    " dist=" + std::to_string(distMeters) + "m dz=" + std::to_string(dzMeters) + "m threshold=" + std::to_string(arrivalThreshold) + "m" +
                    " sitState=" + std::to_string(sitState) +
                    " hasFurn=" + (hasFurn ? "true" : "false") +
                    " pkgType=" + std::to_string(pkgType) +
                    " pace=" + pace);
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId,
                    "approach_actor",
                    arrived,
                    arrived
                        ? (npcName + " reached " + targetName)
                        : (npcName + " stopped too far from " + targetName + " (" + std::to_string(distMeters) + "m)"),
                    "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"target_name\":\"" + EscapeJsonVal(targetName) +
                    "\",\"pace\":\"" + EscapeJsonVal(pace) + "\",\"distance_m\":" + std::to_string(distMeters) +
                    ",\"path_ret\":" + (pathRet ? "true" : "false") +
                    ",\"sit_state\":" + std::to_string(sitState) +
                    ",\"pkg_type\":" + std::to_string(pkgType) +
                    ",\"mode\":\"navmesh_walk\",\"arrived\":" + (arrived ? "true" : "false") + "}"
                );
            };

            struct ApproachActorCallback : public RE::BSScript::IStackCallbackFunctor {
                std::string reqId;
                RE::FormID npcFormId;
                RE::FormID targetFormId;
                RE::FormID markerFormId;
                std::string npcName;
                std::string targetName;
                std::string pace;
                float walkSpeed;
                float stopDistMeters;
                int retriesLeft;
                std::shared_ptr<std::atomic<bool>> completed;
                std::function<void(bool)> onFinish;
                ApproachActorCallback(
                    std::string r, RE::FormID n, RE::FormID t, RE::FormID m, std::string nn, std::string tn,
                    std::string p, float ws, float sd, int retries,
                    std::shared_ptr<std::atomic<bool>> done, std::function<void(bool)> fin)
                    : reqId(std::move(r)), npcFormId(n), targetFormId(t), markerFormId(m),
                      npcName(std::move(nn)), targetName(std::move(tn)),
                      pace(std::move(p)), walkSpeed(ws), stopDistMeters(sd), retriesLeft(retries),
                      completed(std::move(done)), onFinish(std::move(fin)) {}
                void operator()(RE::BSScript::Variable a_result) override {
                    if (completed->load()) return;
                    const bool pathRet = a_result.IsBool() ? a_result.GetBool() : false;
                    auto r = reqId;
                    auto nf = npcFormId;
                    auto tf = targetFormId;
                    auto mf = markerFormId;
                    auto nn = npcName;
                    auto tn = targetName;
                    auto p = pace;
                    float ws = walkSpeed;
                    float sd = stopDistMeters;
                    int retries = retriesLeft;
                    auto done = completed;
                    auto fin = onFinish;
                    if (auto* ti = SKSE::GetTaskInterface()) {
                        ti->AddTask([r, nf, tf, mf, nn, tn, p, ws, sd, retries, pathRet, done, fin]() {
                            if (done->load()) return;
                            auto* a = RE::TESForm::LookupByID<RE::Actor>(nf);
                            auto* b = RE::TESForm::LookupByID<RE::Actor>(tf);
                            auto* m = mf ? RE::TESForm::LookupByID<RE::TESObjectREFR>(mf) : nullptr;
                            float distMeters = 999.0f;
                            const bool tgtSeated = b && (static_cast<bool>(b->GetOccupiedFurniture().get()) ||
                                (b->AsActorState() && b->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal));
                            const float arrivalThreshold = tgtSeated
                                ? (std::max)(sd + 0.55f, 3.4f)
                                : (std::max)(sd + 0.9f, 2.9f);
                            if (a && b && !a->IsDead() && !b->IsDead()) {
                                const auto aPos = a->GetPosition();
                                const auto bPos = b->GetPosition();
                                const float dx = bPos.x - aPos.x;
                                const float dy = bPos.y - aPos.y;
                                distMeters = std::sqrt(dx * dx + dy * dy) / WitnessResolver::kUnitsPerMeter;
                                const float dzMeters = std::abs(bPos.z - aPos.z) / WitnessResolver::kUnitsPerMeter;
                                const bool stillSameWorld = (a->GetParentCell() != nullptr && a->GetParentCell() == b->GetParentCell()) ||
                                    (a->GetWorldspace() != nullptr && a->GetWorldspace() == b->GetWorldspace());
                                if ((distMeters > arrivalThreshold || dzMeters > 1.8f) && retries > 0 && stillSameWorld) {
                                    if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                                        if (auto* policy = vm->GetObjectHandlePolicy()) {
                                            auto handle = policy->GetHandleForObject(
                                                static_cast<RE::VMTypeID>(RE::FormType::ActorCharacter), a);
                                            RE::BSTSmartPointer<RE::BSScript::Object> actorObj;
                                            if (handle != policy->EmptyHandle() &&
                                                vm->FindBoundObject(handle, "Actor", actorObj) && actorObj) {
                                                // Always keep using the ~2.0m navmesh stop-marker `m` for BOTH standing & seated targets
                                                // so catch-up re-paths NEVER switch to direct `b` and shove into the target's capsule!
                                                RE::TESObjectREFR* targetRef = m ? m : static_cast<RE::TESObjectREFR*>(b);
                                                if (m) {
                                                    const float norm = (std::max)(1.0f, std::sqrt(dx * dx + dy * dy));
                                                    const float stepUnits = (tgtSeated ? 2.4f : (std::max)(1.85f, sd)) * WitnessResolver::kUnitsPerMeter;
                                                    m->SetPosition(RE::NiPoint3{
                                                        bPos.x - (dx / norm) * stepUnits,
                                                        bPos.y - (dy / norm) * stepUnits,
                                                        tgtSeated ? aPos.z : bPos.z
                                                    });
                                                    m->MoveToNearestNavmesh();
                                                    targetRef = m;
                                                }
                                                float speedArg = ws;
                                                auto* args = RE::MakeFunctionArguments(std::move(targetRef), std::move(speedArg));
                                                RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb(
                                                    new ApproachActorCallback(r, nf, tf, mf, nn, tn, p, ws, sd, retries - 1, done, fin));
                                                if (vm->DispatchMethodCall(actorObj, "PathToReference", args, cb)) {
                                                    WriteExecLog("ApproachActorCallback catch-up re-path: " + nn + " -> " + tn +
                                                        " (dist=" + std::to_string(distMeters) + "m pathRet=" + (pathRet ? "true" : "false") +
                                                        " via=" + (targetRef == m ? "marker" : "actor") + ")");
                                                    return;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            fin(pathRet);
                        });
                    }
                }
                void SetObject(const RE::BSTSmartPointer<RE::BSScript::Object>&) override {}
            };

            bool dispatchedWalk = false;
            if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                if (auto* policy = vm->GetObjectHandlePolicy()) {
                    auto handle = policy->GetHandleForObject(static_cast<RE::VMTypeID>(RE::FormType::ActorCharacter), a);
                    if (handle != policy->EmptyHandle()) {
                        RE::BSTSmartPointer<RE::BSScript::Object> actorObj;
                        if (!vm->FindBoundObject(handle, "Actor", actorObj) || !actorObj) {
                            if (vm->CreateObject("Actor", actorObj) && actorObj) {
                                if (auto* bindPolicy = vm->GetObjectBindPolicy()) {
                                    bindPolicy->BindObject(actorObj, handle);
                                }
                            }
                        }
                        if (actorObj) {
                            RE::TESObjectREFR* targetRef = pathGoal;
                            float speedArg = walkSpeed;
                            auto* args = RE::MakeFunctionArguments(std::move(targetRef), std::move(speedArg));
                            const int maxRetries = (reqId.rfind("req_ag_", 0) == 0) ? 6 : 2;
                            RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb(
                                new ApproachActorCallback(reqId, npcFid, targetFid, markerFid, npcName, targetName, pace, walkSpeed, stopDistMeters, maxRetries, completed, finishApproach));
                            dispatchedWalk = vm->DispatchMethodCall(actorObj, "PathToReference", args, cb);
                        }
                    }
                }
            }

            if (dispatchedWalk) {
                WriteExecLog("ApproachActor: dispatched PathToReference " + npcName + " -> " + targetName +
                    (markerFid ? " (via front navmesh marker)" : ""));
                // Live 500ms proximity & stall monitor for ActionGraph walks so arrival triggers
                // immediately at <=2.35m and stalled PathToReference never hangs for 60s!
                if (reqId.rfind("req_ag_", 0) == 0) {
                    std::thread([completed, finishApproach, npcFid, targetFid, markerFid, stopDistMeters, walkSpeed, npcName, targetName]() {
                        const float arrivalThreshold = stopDistMeters + 0.55f;
                        auto lastDist = std::make_shared<std::atomic<int>>(99999);
                        auto stallTicks = std::make_shared<std::atomic<int>>(0);
                        auto totalNudges = std::make_shared<std::atomic<int>>(0);
                        int tick = 0;
                        while (!completed->load()) {
                            std::this_thread::sleep_for(std::chrono::milliseconds(500));
                            if (completed->load()) return;
                            ++tick;
                            // Keep walker & target leases alive while actively walking (no fixed walk timeout).
                            if (tick % 40 == 0) {
                                VanillaAiInterceptor::GetSingleton()->AcquireLease(npcFid, 95, "approach_actor");
                                if (targetFid != 0x14) {
                                    VanillaAiInterceptor::GetSingleton()->AcquireLease(targetFid, 90, "approach_target");
                                }
                            }
                            if (auto* ti = SKSE::GetTaskInterface()) {
                                ti->AddTask([completed, finishApproach, npcFid, targetFid, markerFid, arrivalThreshold, walkSpeed, npcName, targetName, lastDist, stallTicks, totalNudges]() {
                                    if (completed->load()) return;
                                    auto* act = RE::TESForm::LookupByID<RE::Actor>(npcFid);
                                    auto* tgt = RE::TESForm::LookupByID<RE::Actor>(targetFid);
                                    if (!act || !tgt || act->IsDead() || tgt->IsDead() || act->IsInCombat()) {
                                        finishApproach(false);
                                        return;
                                    }
                                    const bool sameWorld = (act->GetParentCell() != nullptr && act->GetParentCell() == tgt->GetParentCell()) ||
                                        (act->GetWorldspace() != nullptr && act->GetWorldspace() == tgt->GetWorldspace());
                                    if (!sameWorld) {
                                        finishApproach(false);
                                        return;
                                    }
                                    const auto ap = act->GetPosition();
                                    const auto bp = tgt->GetPosition();
                                    const float dx = bp.x - ap.x;
                                    const float dy = bp.y - ap.y;
                                    const float dm = std::sqrt(dx * dx + dy * dy) / WitnessResolver::kUnitsPerMeter;
                                    const float dzm = std::abs(bp.z - ap.z) / WitnessResolver::kUnitsPerMeter;
                                    if (dm <= arrivalThreshold && dzm <= 1.8f) {
                                        finishApproach(true);
                                        return;
                                    }
                                    const int curCm = static_cast<int>(dm * 100.0f);
                                    const int prevCm = lastDist->exchange(curCm);
                                    if (prevCm - curCm < 15) {
                                        if (stallTicks->fetch_add(1) >= 4) {
                                            stallTicks->store(0);
                                            if (totalNudges->fetch_add(1) >= 18) {
                                                WriteExecLog("ApproachActor monitor giving up after 18 zero-progress nudges: " + npcName + " -> " + targetName +
                                                    " (dist=" + std::to_string(dm) + "m)");
                                                finishApproach(false);
                                                return;
                                            }
                                            const bool inFurn = act->GetOccupiedFurniture().get() ||
                                                (act->AsActorState() && act->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal);
                                            if (inFurn) {
                                                // Request clean furniture exit ONLY via InitiateGetUpPackage (do NOT overwrite runOncePackage
                                                // with InitiateDoNothingPackage or snap animation with IdleForceDefaultState, journal#1064).
                                                VanillaAiInterceptor::ScopedBypass bypass;
                                                act->InitiateGetUpPackage();
                                                WriteExecLog("ApproachActor monitor requesting clean furniture exit: " + npcName);
                                                return;
                                            } else {
                                                VanillaAiInterceptor::ScopedBypass bypass;
                                                act->InitiateDoNothingPackage();
                                            }
                                            if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                                                if (auto* pol = vm->GetObjectHandlePolicy()) {
                                                    auto h = pol->GetHandleForObject(static_cast<RE::VMTypeID>(RE::FormType::ActorCharacter), act);
                                                    RE::BSTSmartPointer<RE::BSScript::Object> obj;
                                                    if (h != pol->EmptyHandle() && vm->FindBoundObject(h, "Actor", obj) && obj) {
                                                        auto* mRef = markerFid ? RE::TESForm::LookupByID<RE::TESObjectREFR>(markerFid) : nullptr;
                                                        RE::TESObjectREFR* tr = mRef ? mRef : static_cast<RE::TESObjectREFR*>(tgt);
                                                        float sp = walkSpeed;
                                                        auto* a2 = RE::MakeFunctionArguments(std::move(tr), std::move(sp));
                                                        RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> noCb;
                                                        vm->DispatchMethodCall(obj, "PathToReference", a2, noCb);
                                                        WriteExecLog("ApproachActor monitor stall nudge: " + npcName + " -> " + targetName +
                                                            " (dist=" + std::to_string(dm) + "m)");
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        stallTicks->store(0);
                                        totalNudges->store(0);
                                    }
                                });
                            }
                        }
                    }).detach();
                }
                return;
            }

            if (markerFid) {
                if (auto* m = RE::TESForm::LookupByID<RE::TESObjectREFR>(markerFid)) {
                    m->Disable();
                    m->SetDelete(true);
                }
            }
            a->EndInterruptPackage(true);
            SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npcFid, false);
            WriteExecLog("ApproachActor failed (no teleport): " + npcName + " -> " + targetName + " (vm dispatch failed)");
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "approach_actor",
                false,
                npcName + " could not path to " + targetName + " without teleport",
                "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"target_name\":\"" + EscapeJsonVal(targetName) + "\",\"reason\":\"cannot_path_without_teleport\"}"
            );
        };

        if (npcInFurniture) {
            // Poll Skyrim's main thread every 150ms (up to 3.6s) until occupiedFurniture is genuinely detached
            // and sitState returns to kNormal before overwriting runOncePackage with kDoNothing + PathToReference (journal#1064).
            std::thread([npcFid, npcName, dispatchPath]() {
                auto ready = std::make_shared<std::atomic<bool>>(false);
                for (int attempt = 0; attempt < 24 && !ready->load(); ++attempt) {
                    std::this_thread::sleep_for(std::chrono::milliseconds(150));
                    if (auto* ti = SKSE::GetTaskInterface()) {
                        ti->AddTask([npcFid, ready]() {
                            if (auto* a = RE::TESForm::LookupByID<RE::Actor>(npcFid)) {
                                const bool hasFurn = static_cast<bool>(a->GetOccupiedFurniture().get());
                                const bool isNormal = !a->AsActorState() ||
                                    a->AsActorState()->GetSitSleepState() == RE::SIT_SLEEP_STATE::kNormal;
                                if (!hasFurn && isNormal) {
                                    ready->store(true);
                                }
                            } else {
                                ready->store(true);
                            }
                        });
                    }
                }
                if (auto* ti = SKSE::GetTaskInterface()) {
                    ti->AddTask([npcName, ready, dispatchPath]() {
                        WriteExecLog("ApproachActor: furniture exit wait done for " + npcName +
                            " (detached=" + (ready->load() ? "true" : "timeout") + ")");
                        dispatchPath();
                    });
                }
            }).detach();
        } else {
            dispatchPath();
        }
    });
}

void GameCommandExecutor::ExecuteApproachObject(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string itemRefId = ExtractJsonString(json, "item_ref_id");
    std::string pace = ExtractJsonString(json, "pace");
    float walkSpeed = static_cast<float>(ExtractJsonNumber(json, "walk_speed", 0.75));
    if (pace == "walk") {
        walkSpeed = 0.75f;
    } else if (pace == "run" || pace == "sprint") {
        walkSpeed = 1.0f;
    }
    if (walkSpeed < 0.25f) walkSpeed = 0.25f;
    if (walkSpeed > 1.0f) walkSpeed = 1.0f;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "approach_object", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, itemRefId, pace, walkSpeed]() {
        RE::Actor* npc = ResolveActorStrict(npcId);
        RE::FormID ifid = ParseHexFormId(itemRefId);
        auto* iform = ifid ? RE::TESForm::LookupByID(ifid) : nullptr;
        auto* itemRef = iform ? iform->As<RE::TESObjectREFR>() : nullptr;

        if (!npc || !itemRef || itemRef->IsDisabled() || itemRef->IsDeleted()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_object", false,
                "Actor or ground item not found (npc=" + npcId + ", item=" + itemRefId + ")", "{}");
            return;
        }
        VanillaAiInterceptor::GetSingleton()->AcquireLease(npc->GetFormID(), 65, "approach_object");
        {
            auto& rt = npc->GetActorRuntimeData();
            rt.boolFlags.reset(RE::Actor::BOOL_FLAGS::kMovementBlocked);
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kHeadingFixed);
            rt.boolBits.reset(RE::Actor::BOOL_BITS::kShouldRotateToTrack);
            if (auto* proc = rt.currentProcess) {
                proc->StopCurrentIdle(npc, true);
            }
            VanillaAiInterceptor::ScopedBypass bypass;
            npc->InitiateDoNothingPackage();
        }
        if (npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_object", false, "Dead actor cannot approach object", "{}");
            return;
        }

        const char* rawNpcName = npc->GetName();
        const char* rawItemName = itemRef->GetName();
        std::string npcName = (rawNpcName && rawNpcName[0] != '\0') ? rawNpcName : npcId;
        std::string itemName = (rawItemName && rawItemName[0] != '\0') ? rawItemName : itemRefId;

        const float currentDistM = npc->GetPosition().GetDistance(itemRef->GetPosition()) / WitnessResolver::kUnitsPerMeter;
        if (currentDistM <= 1.8f) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "approach_object", true,
                npcName + " already beside " + itemName,
                "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"item_name\":\"" + EscapeJsonVal(itemName) +
                "\",\"distance_m\":" + std::to_string(currentDistM) + ",\"mode\":\"already_close\"}");
            return;
        }

        struct ApproachObjectCallback : public RE::BSScript::IStackCallbackFunctor {
            std::string reqId;
            RE::FormID npcFormId;
            RE::FormID itemFormId;
            std::string npcName;
            std::string itemName;
            std::string pace;
            ApproachObjectCallback(
                std::string r, RE::FormID n, RE::FormID it, std::string nn, std::string iname, std::string p)
                : reqId(std::move(r)), npcFormId(n), itemFormId(it),
                  npcName(std::move(nn)), itemName(std::move(iname)), pace(std::move(p)) {}
            void operator()(RE::BSScript::Variable) override {
                auto r = reqId;
                auto nf = npcFormId;
                auto itf = itemFormId;
                auto nn = npcName;
                auto iname = itemName;
                auto p = pace;
                if (auto* ti = SKSE::GetTaskInterface()) {
                    ti->AddTask([r, nf, itf, nn, iname, p]() {
                        auto* a = RE::TESForm::LookupByID<RE::Actor>(nf);
                        auto* obj = RE::TESForm::LookupByID<RE::TESObjectREFR>(itf);
                        float distM = 999.0f;
                        if (a && obj && !a->IsDead() && !obj->IsDisabled() && !obj->IsDeleted()) {
                            const auto aPos = a->GetPosition();
                            const auto oPos = obj->GetPosition();
                            const float dx = oPos.x - aPos.x;
                            const float dy = oPos.y - aPos.y;
                            distM = aPos.GetDistance(oPos) / WitnessResolver::kUnitsPerMeter;
                            if (dx * dx + dy * dy > 1.0f) {
                                a->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(dx, dy) });
                            }
                        }
                        const bool arrived = (distM <= 2.5f);
                        SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(nf, false);
                        if (r.rfind("req_ag_", 0) != 0) {
                            VanillaAiInterceptor::GetSingleton()->ReleaseLease(nf, true);
                        }
                        WriteExecLog("ApproachObjectCallback: " + nn + " -> " + iname +
                            " dist=" + std::to_string(distM) + "m arrived=" + (arrived ? "true" : "false"));
                        SidecarClient::GetSingleton()->SendCommandAck(
                            r,
                            "approach_object",
                            arrived,
                            arrived ? (nn + " reached " + iname) : ("Could not reach " + iname + " (dist=" + std::to_string(distM) + "m)"),
                            "{\"npc_name\":\"" + EscapeJsonVal(nn) + "\",\"item_name\":\"" + EscapeJsonVal(iname) +
                            "\",\"pace\":\"" + EscapeJsonVal(p) + "\",\"distance_m\":" + std::to_string(distM) +
                            ",\"mode\":\"navmesh_walk\"}"
                        );
                    });
                }
            }
            void SetObject(const RE::BSTSmartPointer<RE::BSScript::Object>&) override {}
        };

        bool dispatchedWalk = false;
        const bool sameCell = (npc->GetParentCell() != nullptr && npc->GetParentCell() == itemRef->GetParentCell());
        if (sameCell) {
            if (npc->AsActorState() && npc->AsActorState()->GetSitSleepState() != RE::SIT_SLEEP_STATE::kNormal) {
                WriteExecLog("ApproachObject: requesting clean furniture exit for " + npcName);
                VanillaAiInterceptor::ScopedBypass bypass;
                npc->InitiateGetUpPackage();
            }
            SpatialAudioPlayer::GetSingleton()->SetActorWalkingToGoal(npc->GetFormID(), true);
            if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                if (auto* policy = vm->GetObjectHandlePolicy()) {
                    auto handle = policy->GetHandleForObject(static_cast<RE::VMTypeID>(RE::FormType::ActorCharacter), npc);
                    if (handle != policy->EmptyHandle()) {
                        RE::BSTSmartPointer<RE::BSScript::Object> actorObj;
                        if (!vm->FindBoundObject(handle, "Actor", actorObj) || !actorObj) {
                            if (vm->CreateObject("Actor", actorObj) && actorObj) {
                                if (auto* bindPolicy = vm->GetObjectBindPolicy()) {
                                    bindPolicy->BindObject(actorObj, handle);
                                }
                            }
                        }
                        if (actorObj) {
                            RE::TESObjectREFR* targetRef = itemRef;
                            float speedArg = walkSpeed;
                            auto* args = RE::MakeFunctionArguments(std::move(targetRef), std::move(speedArg));
                            RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb(
                                new ApproachObjectCallback(reqId, npc->GetFormID(), itemRef->GetFormID(), npcName, itemName, pace));
                            dispatchedWalk = vm->DispatchMethodCall(actorObj, "PathToReference", args, cb);
                        }
                    }
                }
            }
        }

        if (dispatchedWalk) {
            WriteExecLog("ApproachObject: dispatched PathToReference " + npcName + " -> " + itemName);
            return;
        }

        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "approach_object", false,
            "PathToReference unavailable or item in another cell", "{}");
    });
}

void GameCommandExecutor::ExecutePickupItem(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string itemRefId = ExtractJsonString(json, "item_ref_id");
    std::string fallbackItemName = ExtractJsonString(json, "item_name");

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "pickup_item", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, itemRefId, fallbackItemName]() {
        RE::Actor* npc = ResolveActorStrict(npcId);
        RE::FormID ifid = ParseHexFormId(itemRefId);
        auto* iform = ifid ? RE::TESForm::LookupByID(ifid) : nullptr;
        auto* itemRef = iform ? iform->As<RE::TESObjectREFR>() : nullptr;

        if (!npc || !itemRef || itemRef->IsDisabled() || itemRef->IsDeleted()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "pickup_item", false,
                "Actor or ground item not found (npc=" + npcId + ", item=" + itemRefId + ")", "{}");
            return;
        }
        if (npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "pickup_item", false, "Dead actor cannot pick up items", "{}");
            return;
        }

        const char* rawNpcName = npc->GetName();
        const char* rawItemName = itemRef->GetName();
        std::string npcName = (rawNpcName && rawNpcName[0] != '\0') ? rawNpcName : npcId;
        std::string itemName = (rawItemName && rawItemName[0] != '\0')
            ? std::string(rawItemName)
            : (fallbackItemName.empty() ? itemRefId : fallbackItemName);

        // STRICT PHYSICAL REACH GATE (journal#934, M54-3): refuse telekinetic pickup beyond 2.5m!
        constexpr float kMaxPickupReachMeters = 2.5f;
        const float distM = npc->GetPosition().GetDistance(itemRef->GetPosition()) / WitnessResolver::kUnitsPerMeter;
        if (distM > kMaxPickupReachMeters) {
            WriteExecLog("PickupItem REJECTED (too_far): " + npcName + " -> " + itemName +
                " dist=" + std::to_string(distM) + "m (> 2.5m)");
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "pickup_item",
                false,
                "too_far",
                "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"item_name\":\"" + EscapeJsonVal(itemName) +
                "\",\"distance_m\":" + std::to_string(distM) + ",\"max_reach_m\":2.5}"
            );
            return;
        }

        npc->PickUpObject(itemRef, 1, false, true);
        WriteExecLog("PickupItem OK: " + npcName + " picked up " + itemName + " (dist=" + std::to_string(distM) + "m)");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "pickup_item",
            true,
            npcName + " picked up " + itemName,
            "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"item_name\":\"" + EscapeJsonVal(itemName) +
            "\",\"item_ref_id\":\"" + EscapeJsonVal(itemRefId) + "\",\"distance_m\":" + std::to_string(distM) + "}"
        );
    });
}

static RE::TESBoundObject* FindInventoryItemByNameOrId(RE::Actor* actor, const std::string& query) {
    if (!actor || query.empty()) return nullptr;
    RE::FormID qFid = ParseHexFormId(query);
    std::string qLower = query;
    std::transform(qLower.begin(), qLower.end(), qLower.begin(),
        [](unsigned char c) { return static_cast<char>(std::tolower(c)); });

    auto inv = actor->GetInventory();
    RE::TESBoundObject* partialMatch = nullptr;
    for (auto& [obj, data] : inv) {
        if (!obj || data.first <= 0) continue;
        if (qFid != 0 && obj->GetFormID() == qFid) return obj;
        const char* rawName = obj->GetName();
        if (!rawName || rawName[0] == '\0') continue;
        std::string nLower = rawName;
        std::transform(nLower.begin(), nLower.end(), nLower.begin(),
            [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
        if (nLower == qLower) return obj;
        if (!partialMatch && nLower.find(qLower) != std::string::npos) {
            partialMatch = obj;
        }
    }
    return partialMatch;
}

void GameCommandExecutor::ExecuteDropItem(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string itemName = ExtractJsonString(json, "item_name");
    int count = static_cast<int>(ExtractJsonNumber(json, "count", 1.0));
    if (count < 1) count = 1;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "drop_item", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, itemName, count]() {
        RE::Actor* npc = ResolveActorStrict(npcId);
        if (!npc || npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "drop_item", false, "Actor not found or dead (" + npcId + ")", "{}");
            return;
        }
        const char* rawNpcName = npc->GetName();
        std::string npcName = (rawNpcName && rawNpcName[0] != '\0') ? rawNpcName : npcId;
        RE::TESBoundObject* item = FindInventoryItemByNameOrId(npc, itemName);
        if (!item) {
            WriteExecLog("DropItem FAILED (not in inventory): " + npcName + " -> " + itemName);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "drop_item", false,
                npcName + " does not have '" + itemName + "' in inventory", "{}");
            return;
        }
        const char* rawItemName = item->GetName();
        std::string resolvedName = (rawItemName && rawItemName[0] != '\0') ? rawItemName : itemName;
        npc->RemoveItem(item, count, RE::ITEM_REMOVE_REASON::kDropping, nullptr, nullptr);
        WriteExecLog("DropItem OK: " + npcName + " dropped " + std::to_string(count) + "x " + resolvedName);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "drop_item",
            true,
            npcName + " dropped " + resolvedName,
            "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"item_name\":\"" + EscapeJsonVal(resolvedName) +
            "\",\"count\":" + std::to_string(count) + "}"
        );
    });
}

// M65-3 (journal#1146, #1149): Match inventory entries by custom ExtraTextDisplayData name,
// base object name, or FormID, returning the exact ExtraDataList* so custom names survive TransferItem!
static bool FindInventoryEntryByNameOrId(
    RE::Actor* actor,
    const std::string& query,
    RE::TESBoundObject*& outObj,
    RE::ExtraDataList*& outExtra,
    std::string& outDisplayName) {
    outObj = nullptr;
    outExtra = nullptr;
    outDisplayName.clear();
    if (!actor || query.empty()) return false;

    RE::FormID qFid = ParseHexFormId(query);
    std::string qLower = query;
    std::transform(qLower.begin(), qLower.end(), qLower.begin(),
        [](unsigned char c) { return static_cast<char>(std::tolower(c)); });

    auto* changes = actor->GetInventoryChanges();
    if (changes && changes->entryList) {
        for (auto* entry : *changes->entryList) {
            if (!entry || !entry->object || entry->countDelta <= 0) continue;
            RE::ExtraDataList* customExtra = nullptr;
            std::string customDisplay;
            if (entry->extraLists) {
                for (auto* xl : *entry->extraLists) {
                    if (!xl) continue;
                    if (auto* td = xl->GetByType<RE::ExtraTextDisplayData>()) {
                        const char* dn = td->GetDisplayName(entry->object, 1.0f);
                        if (dn && dn[0] != '\0') {
                            customDisplay = dn;
                            customExtra = xl;
                            break;
                        }
                    }
                }
            }
            if (!customDisplay.empty()) {
                std::string dLower = customDisplay;
                std::transform(dLower.begin(), dLower.end(), dLower.begin(),
                    [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
                if (dLower == qLower || dLower.find(qLower) != std::string::npos || customDisplay == query) {
                    outObj = entry->object;
                    outExtra = customExtra;
                    outDisplayName = customDisplay;
                    return true;
                }
            }
            if (qFid != 0 && entry->object->GetFormID() == qFid) {
                outObj = entry->object;
                outExtra = customExtra;
                outDisplayName = !customDisplay.empty() ? customDisplay
                    : (entry->object->GetName() ? entry->object->GetName() : query);
                return true;
            }
        }
    }

    if (auto* fallback = FindInventoryItemByNameOrId(actor, query)) {
        outObj = fallback;
        outExtra = nullptr;
        outDisplayName = (fallback->GetName() && fallback->GetName()[0] != '\0')
            ? fallback->GetName() : query;
        return true;
    }
    return false;
}

void GameCommandExecutor::ExecuteTransferItem(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string targetId = ExtractJsonString(json, "target_actor_id");
    std::string itemName = ExtractJsonString(json, "item_name");
    std::string direction = ExtractJsonString(json, "direction");
    bool playHandoverAnim = ExtractJsonBool(json, "play_handover_anim", true);
    if (direction.empty()) direction = "give";
    int count = static_cast<int>(ExtractJsonNumber(json, "count", 1.0));
    if (count < 1) count = 1;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "transfer_item", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, targetId, itemName, direction, count, playHandoverAnim]() {
        RE::Actor* npc = ResolveActorStrict(npcId);
        RE::Actor* target = (targetId == "player")
            ? static_cast<RE::Actor*>(RE::PlayerCharacter::GetSingleton())
            : ResolveActorStrict(targetId);
        if (!npc || !target || npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "transfer_item", false,
                "Actor or target not found (" + npcId + " <-> " + targetId + ")", "{}");
            return;
        }
        RE::Actor* from = (direction == "take") ? target : npc;
        RE::Actor* to = (direction == "take") ? npc : target;
        // M70-2 (journal#1199): Prevent telekinetic cross-cell or long-range transfers (>5.0m).
        {
            auto* c1 = from->GetParentCell();
            auto* c2 = to->GetParentCell();
            const float distM = from->GetPosition().GetDistance(to->GetPosition()) / 70.0f;
            const bool sameSpace = (c1 && c2) && ((c1 == c2) || (!c1->IsInteriorCell() && !c2->IsInteriorCell() && from->GetWorldspace() == to->GetWorldspace()));
            if (!sameSpace || distM > 5.0f) {
                WriteExecLog("TransferItem REJECTED (unreachable, sameSpace=" + std::string(sameSpace ? "true" : "false") + ", dist=" + std::to_string(distM) + "m)");
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "transfer_item", false, "target_unreachable:too_far_for_transfer",
                    "{\"reachable\":false,\"distance_m\":" + std::to_string(distM) + "}");
                return;
            }
        }
        const char* rawFrom = from->GetName();
        const char* rawTo = to->GetName();
        std::string fromName = (rawFrom && rawFrom[0] != '\0') ? rawFrom : npcId;
        std::string toName = (rawTo && rawTo[0] != '\0') ? rawTo : targetId;

        RE::TESBoundObject* item = nullptr;
        RE::ExtraDataList* extraList = nullptr;
        std::string resolvedName;
        if (!FindInventoryEntryByNameOrId(from, itemName, item, extraList, resolvedName) || !item) {
            WriteExecLog("TransferItem FAILED (not in inventory): " + fromName + " -> " + itemName);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "transfer_item", false,
                fromName + " does not have '" + itemName + "'", "{}");
            return;
        }

        // Play IdleGive handover animation on the giver before transferring (M65-3).
        if (playHandoverAnim && from != RE::PlayerCharacter::GetSingleton()) {
            from->NotifyAnimationGraph("IdleGive");
        }

        // Pass exact ExtraDataList* so custom ExtraTextDisplayData name survives transfer!
        from->RemoveItem(item, count, RE::ITEM_REMOVE_REASON::kRemove, extraList, to);
        std::string hud = fromName + " gave " + resolvedName + " to " + toName;
        RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
        WriteExecLog("TransferItem OK (extraPreserved=" + std::string(extraList ? "true" : "false") +
            ", idleGive=" + std::string(playHandoverAnim ? "true" : "false") + "): " +
            std::to_string(count) + "x " + resolvedName + " (" + fromName + " -> " + toName + ")");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "transfer_item",
            true,
            hud,
            "{\"from\":\"" + EscapeJsonVal(fromName) + "\",\"to\":\"" + EscapeJsonVal(toName) +
            "\",\"item_name\":\"" + EscapeJsonVal(resolvedName) + "\",\"count\":" + std::to_string(count) +
            ",\"direction\":\"" + EscapeJsonVal(direction) +
            "\",\"custom_name_preserved\":" + std::string(extraList ? "true" : "false") + "}"
        );
    });
}

// M67-2 (journal#1169, INV-3): Track active verbal inventory handover NPC and snapshot their
// inventory into sidecar when GiftMenu / ContainerMenu closes.
namespace {
    std::mutex g_handoverInvMutex;
    RE::FormID g_handoverInvNpcFid = 0;
    std::string g_handoverInvNpcId;
    std::atomic<bool> g_handoverMenuSinkInstalled{ false };

    void SnapshotAndSendNpcInventory(RE::Actor* actor, const std::string& fallbackNpcId) {
        if (!actor) return;
        const char* rawName = actor->GetName();
        std::string npcName = (rawName && rawName[0] != '\0') ? rawName : fallbackNpcId;
        std::string npcIdStr = !fallbackNpcId.empty()
            ? fallbackNpcId
            : WitnessResolver::FormatFormId(actor->GetFormID());

        std::vector<SidecarClient::NpcInventoryItemPayload> payload;
        auto inv = actor->GetInventory();
        payload.reserve(inv.size());
        for (auto& [obj, data] : inv) {
            if (!obj || data.first <= 0) continue;
            std::string displayName;
            if (data.second && data.second->extraLists) {
                for (auto* xl : *data.second->extraLists) {
                    if (!xl) continue;
                    if (auto* td = xl->GetByType<RE::ExtraTextDisplayData>()) {
                        const char* dn = td->GetDisplayName(obj, 1.0f);
                        if (dn && dn[0] != '\0') {
                            displayName = dn;
                            break;
                        }
                    }
                }
            }
            if (displayName.empty()) {
                const char* baseName = obj->GetName();
                if (!baseName || baseName[0] == '\0') continue;
                displayName = baseName;
            }
            SidecarClient::NpcInventoryItemPayload entry;
            entry.formId = WitnessResolver::FormatFormId(obj->GetFormID());
            entry.name = std::move(displayName);
            entry.count = static_cast<uint32_t>(data.first);
            payload.push_back(std::move(entry));
            if (payload.size() >= 64) break;
        }
        SidecarClient::GetSingleton()->SendNpcInventoryUpdated(npcIdStr, npcName, payload);
        WriteExecLog("OpenNpcInventory: synced " + std::to_string(payload.size()) +
            " inventory items for " + npcName + " (" + npcIdStr + ")");
    }

    class HandoverInventoryMenuSink : public RE::BSTEventSink<RE::MenuOpenCloseEvent> {
    public:
        static HandoverInventoryMenuSink* GetSingleton() {
            static HandoverInventoryMenuSink inst;
            return &inst;
        }

        RE::BSEventNotifyControl ProcessEvent(
            const RE::MenuOpenCloseEvent* event,
            RE::BSTEventSource<RE::MenuOpenCloseEvent>*
        ) override {
            if (!event || event->opening) {
                return RE::BSEventNotifyControl::kContinue;
            }
            if (event->menuName != RE::GiftMenu::MENU_NAME &&
                event->menuName != RE::ContainerMenu::MENU_NAME) {
                return RE::BSEventNotifyControl::kContinue;
            }
            RE::FormID fid = 0;
            std::string npcId;
            {
                std::lock_guard<std::mutex> lk(g_handoverInvMutex);
                fid = g_handoverInvNpcFid;
                npcId = g_handoverInvNpcId;
                g_handoverInvNpcFid = 0;
                g_handoverInvNpcId.clear();
            }
            if (fid != 0) {
                if (auto* tasks = SKSE::GetTaskInterface()) {
                    tasks->AddTask([fid, npcId]() {
                        if (auto* actor = RE::TESForm::LookupByID<RE::Actor>(fid)) {
                            SnapshotAndSendNpcInventory(actor, npcId);
                        }
                    });
                }
            }
            return RE::BSEventNotifyControl::kContinue;
        }
    };

    void EnsureHandoverMenuSinkInstalled() {
        if (g_handoverMenuSinkInstalled.load()) return;
        if (auto* ui = RE::UI::GetSingleton()) {
            if (!g_handoverMenuSinkInstalled.exchange(true)) {
                ui->AddEventSink<RE::MenuOpenCloseEvent>(HandoverInventoryMenuSink::GetSingleton());
                WriteExecLog("HandoverInventoryMenuSink installed on RE::UI");
            }
        }
    }
}

void GameCommandExecutor::ExecuteOpenNpcInventory(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string mode = ExtractJsonString(json, "mode");
    if (mode.empty()) mode = "gift";

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "open_npc_inventory", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, mode]() {
        EnsureHandoverMenuSinkInstalled();
        RE::Actor* npc = ResolveActorStrict(npcId);
        if (!npc || npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "open_npc_inventory", false, "NPC not found or dead: " + npcId, "{}");
            return;
        }
        const char* rawName = npc->GetName();
        std::string npcName = (rawName && rawName[0] != '\0') ? rawName : npcId;
        {
            std::lock_guard<std::mutex> lk(g_handoverInvMutex);
            g_handoverInvNpcFid = npc->GetFormID();
            g_handoverInvNpcId = npcId;
        }

        bool opened = false;
        if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
            auto* policy = vm->GetObjectHandlePolicy();
            if (policy) {
                RE::VMHandle handle = policy->GetHandleForObject(RE::Actor::FORMTYPE, npc);
                RE::BSTSmartPointer<RE::BSScript::Object> actorObj;
                if (handle != policy->EmptyHandle() && vm->FindBoundObject(handle, "Actor", actorObj) && actorObj) {
                    RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> noCb;
                    if (mode == "container") {
                        auto* args = RE::MakeFunctionArguments(true);
                        opened = vm->DispatchMethodCall(actorObj, "OpenInventory", args, noCb);
                    } else {
                        RE::BGSListForm* noFilter = nullptr;
                        auto* args = RE::MakeFunctionArguments(true, std::move(noFilter), false, false);
                        opened = vm->DispatchMethodCall(actorObj, "ShowGiftMenu", args, noCb);
                    }
                }
            }
        }

        WriteExecLog("ExecuteOpenNpcInventory (" + mode + ") for " + npcName +
            ": dispatched=" + std::string(opened ? "true" : "false"));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "open_npc_inventory",
            opened,
            opened ? ("Opened " + mode + " inventory for " + npcName) : ("Failed to open inventory for " + npcName),
            "{\"npc_id\":\"" + EscapeJsonVal(npcId) + "\",\"npc_name\":\"" + EscapeJsonVal(npcName) +
            "\",\"mode\":\"" + EscapeJsonVal(mode) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteCloseMenu(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string menuName = ExtractJsonString(json, "menu_name");
    if (menuName.empty()) menuName = "all_overlays";

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "close_menu", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, menuName]() {
        auto* ui = RE::UI::GetSingleton();
        auto* queue = RE::UIMessageQueue::GetSingleton();
        if (!ui || !queue) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "close_menu", false, "UI or UIMessageQueue unavailable", "{}");
            return;
        }
        std::vector<std::string> targets;
        if (menuName == "all_overlays") {
            targets = {
                "GiftMenu", "ContainerMenu", "BarterMenu", "TweenMenu",
                "InventoryMenu", "MagicMenu", "MapMenu", "StatsMenu", "MessageBoxMenu"
            };
        } else {
            targets.push_back(menuName);
        }
        std::string closedList;
        int closedCount = 0;
        for (const auto& m : targets) {
            if (ui->IsMenuOpen(m)) {
                queue->AddMessage(m, RE::UI_MESSAGE_TYPE::kHide, nullptr);
                if (!closedList.empty()) closedList += ",";
                closedList += m;
                ++closedCount;
            }
        }
        WriteExecLog("ExecuteCloseMenu (" + menuName + "): closed=" + std::to_string(closedCount) + " [" + closedList + "]");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "close_menu",
            true,
            closedCount > 0 ? ("Closed menus: " + closedList) : ("No matching open menus for: " + menuName),
            "{\"menu_name\":\"" + EscapeJsonVal(menuName) + "\",\"closed_count\":" + std::to_string(closedCount) +
            ",\"closed\":\"" + EscapeJsonVal(closedList) + "\"}"
        );
    });
}

void GameCommandExecutor::ExecuteFleeFromActor(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string threatId = ExtractJsonString(json, "threat_actor_id");
    float distMeters = static_cast<float>(ExtractJsonNumber(json, "distance_meters", 15.0));
    if (distMeters < 4.0f) distMeters = 4.0f;
    if (distMeters > 40.0f) distMeters = 40.0f;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "flee_from_actor", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, npcId, threatId, distMeters]() {
        RE::FormID nfid = ParseHexFormId(npcId);
        auto* nform = nfid ? RE::TESForm::LookupByID(nfid) : nullptr;
        auto* npc = nform ? nform->As<RE::Actor>() : nullptr;
        RE::Actor* threat = ResolveActorByIdOrPlayer(threatId);

        if (!npc || !threat) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "flee_from_actor", false,
                "Actor not found (npc=" + npcId + ", threat=" + threatId + ")", "{}");
            return;
        }
        if (npc->IsDead()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "flee_from_actor", false, "Dead actor cannot flee", "{}");
            return;
        }

        const char* rawNpcName = npc->GetName();
        std::string npcName = (rawNpcName && rawNpcName[0] != '\0') ? rawNpcName : npcId;
        const auto nPos = npc->GetPosition();
        const auto tPos = threat->GetPosition();
        float dx = nPos.x - tPos.x;
        float dy = nPos.y - tPos.y;
        float len = std::sqrt(dx * dx + dy * dy);
        if (len < 1.0f) {
            dx = 1.0f;
            dy = 0.0f;
            len = 1.0f;
        }
        const float units = distMeters * WitnessResolver::kUnitsPerMeter;
        RE::NiPoint3 dest{
            nPos.x + (dx / len) * units,
            nPos.y + (dy / len) * units,
            nPos.z
        };
        npc->SetPosition(dest, true);
        npc->MoveToNearestNavmesh();
        npc->SetAngle(RE::NiPoint3{ 0.0f, 0.0f, std::atan2(dx, dy) });
        WriteExecLog("FleeFromActor ok: " + npcName + " fled " + std::to_string(distMeters) + "m");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "flee_from_actor",
            true,
            npcName + " fled from threat",
            "{\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"distance_meters\":" + std::to_string(distMeters) + "}"
        );
    });
}

void GameCommandExecutor::ExecuteSetGodMode(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    bool desired = ExtractJsonBool(json, "enabled", true);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_god_mode", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, desired]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "set_god_mode", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        bool cur = RE::PlayerCharacter::IsGodMode();
        if (cur != desired) {
            RunConsoleScriptOnPlayer(player, "tgm");
        }
        bool now = RE::PlayerCharacter::IsGodMode();
        std::string hud = std::string("[DEV] God Mode: ") + (now ? "ON" : "OFF");
        RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
        WriteExecLog("SetGodMode: desired=" + std::string(desired ? "true" : "false") +
                     " actual=" + std::string(now ? "true" : "false"));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "set_god_mode",
            true,
            hud,
            std::string("{\"god_mode\":") + (now ? "true" : "false") + "}"
        );
    });
}

void GameCommandExecutor::ExecuteSetTimescale(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    double rawTs = ExtractJsonNumber(json, "timescale", 20.0);
    if (rawTs < 1.0) rawTs = 1.0;
    if (rawTs > 10000.0) rawTs = 10000.0;
    float desired = static_cast<float>(rawTs);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_timescale", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, desired]() {
        auto* cal = RE::Calendar::GetSingleton();
        auto* player = RE::PlayerCharacter::GetSingleton();
        float actual = desired;
        double gameHours = 0.0;
        if (cal) {
            if (cal->timeScale) {
                cal->timeScale->value = desired;
                actual = cal->timeScale->value;
            } else if (player) {
                std::ostringstream cmd;
                cmd << "set timescale to " << static_cast<int>(desired);
                RunConsoleScriptOnPlayer(player, cmd.str());
            }
            gameHours = static_cast<double>(cal->GetHoursPassed());
        } else if (player) {
            std::ostringstream cmd;
            cmd << "set timescale to " << static_cast<int>(desired);
            RunConsoleScriptOnPlayer(player, cmd.str());
        } else {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "set_timescale", false, "Calendar and PlayerCharacter unavailable", "{}");
            return;
        }

        std::ostringstream hud;
        hud << "[DEV] Timescale: " << static_cast<int>(actual);
        RE::SendHUDMessage::ShowHUDMessage(hud.str().c_str());
        WriteExecLog("SetTimescale: desired=" + std::to_string(desired) +
                     " actual=" + std::to_string(actual) +
                     " gameHours=" + std::to_string(gameHours));
        std::ostringstream data;
        data << "{\"timescale\":" << actual << ",\"game_time_hours\":" << gameHours << "}";
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_timescale", true, hud.str(), data.str());
    });
}

void GameCommandExecutor::ExecuteSetPlayerState(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    const bool hasWeapon = json.find("\"weapon_drawn\":true") != std::string::npos ||
                           json.find("\"weapon_drawn\":false") != std::string::npos;
    const bool wantWeapon = json.find("\"weapon_drawn\":true") != std::string::npos;
    const bool hasSneak = json.find("\"sneaking\":true") != std::string::npos ||
                          json.find("\"sneaking\":false") != std::string::npos;
    const bool wantSneak = json.find("\"sneaking\":true") != std::string::npos;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_player_state", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, hasWeapon, wantWeapon, hasSneak, wantSneak]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "set_player_state", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        if (hasWeapon) {
            player->DrawWeaponMagicHands(wantWeapon);
        }
        if (hasSneak) {
            if (auto* st = player->AsActorState()) {
                st->actorState1.sneaking = wantSneak ? 1 : 0;
            }
            player->NotifyAnimationGraph(wantSneak ? "SneakStart" : "SneakStop");
        }
        bool curWeapon = false;
        if (auto* st = player->AsActorState()) {
            curWeapon = st->IsWeaponDrawn();
        }
        bool curSneak = player->IsSneaking();
        std::ostringstream data;
        data << "{\"weapon_drawn\":" << (curWeapon ? "true" : "false")
             << ",\"sneaking\":" << (curSneak ? "true" : "false") << "}";
        WriteExecLog("SetPlayerState ok: " + data.str());
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "set_player_state",
            true,
            "Updated player state",
            data.str()
        );
    });
}

void GameCommandExecutor::ExecuteSimulateAttackNpc(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string targetId = ExtractJsonString(json, "target_id");
    bool kill = ExtractJsonBool(json, "kill", false);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "simulate_attack_npc", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, targetId, kill]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        RE::FormID fid = ParseHexFormId(targetId);
        auto* form = fid ? RE::TESForm::LookupByID(fid) : nullptr;
        auto* target = form ? form->As<RE::Actor>() : nullptr;
        if (!player || !target) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "simulate_attack_npc", false, "Target actor not found: " + targetId, "{}");
            return;
        }
        const char* rawName = target->GetName();
        std::string targetName = (rawName && rawName[0] != '\0') ? rawName : targetId;
        auto loc = WitnessResolver::ResolveLocationId(target);
        auto witnesses = WitnessResolver::ResolveWitnesses(
            target,
            25.0f,
            18.0f,
            WitnessChannel::SightOrHearing,
            target->GetFormID()
        );
        double gameHours = 0.0;
        if (auto* cal = RE::Calendar::GetSingleton()) {
            gameHours = static_cast<double>(cal->GetHoursPassed());
        }

        if (kill) {
            target->KillImmediate();
            // Also guarantee sidecar receives ActorDeath with resolved witnesses even if essential/protected
            SidecarClient::GetSingleton()->SendActorDeath(
                "player", targetId, targetName, loc, gameHours, witnesses
            );
        } else {
            if (auto* av = target->AsActorValueOwner()) {
                av->DamageActorValue(RE::ActorValue::kHealth, 15.0f);
            }
            target->StartCombat(player);
            SidecarClient::GetSingleton()->SendCombatHit(
                "player", targetId, loc, gameHours, witnesses
            );
        }

        std::ostringstream data;
        data << "{\"target_id\":\"" << EscapeJsonVal(targetId)
             << "\",\"target_name\":\"" << EscapeJsonVal(targetName)
             << "\",\"kill\":" << (kill ? "true" : "false")
             << ",\"witness_count\":" << witnesses.size() << "}";
        WriteExecLog("SimulateAttackNpc ok: " + data.str());
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "simulate_attack_npc",
            true,
            (kill ? "Killed " : "Attacked ") + targetName,
            data.str()
        );
    });
}

void GameCommandExecutor::ExecuteQueryGameState(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    bool openLatestNote = ExtractJsonBool(json, "open_latest_courier_note", false);
    std::string screenshotPath = ExtractJsonString(json, "screenshot_path");
    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "query_game_state", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, openLatestNote, screenshotPath]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "query_game_state", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        const auto pPos = player->GetPosition();
        const std::string locId = WitnessResolver::ResolveLocationId(player);
        const bool godMode = RE::PlayerCharacter::IsGodMode();
        const bool sneaking = player->IsSneaking();
        bool weaponDrawn = false;
        if (auto* st = player->AsActorState()) {
            weaponDrawn = st->IsWeaponDrawn();
        }
        std::string cellName;
        if (auto* cell = player->GetParentCell()) {
            const char* cn = cell->GetName();
            if (cn && cn[0] != '\0') cellName = cn;
        }

        struct NearNpc {
            std::string id;
            std::string name;
            float dist;
            bool dead;
        };
        std::vector<NearNpc> nearby;
        if (auto* pl = RE::ProcessLists::GetSingleton()) {
            for (auto& handle : pl->highActorHandles) {
                auto ptr = handle.get();
                auto* a = ptr.get();
                if (!a || a == player || !a->HasKeywordString("ActorTypeNPC")) continue;
                const auto ap = a->GetPosition();
                const float dx = ap.x - pPos.x;
                const float dy = ap.y - pPos.y;
                const float dz = ap.z - pPos.z;
                const float dist = std::sqrt(dx * dx + dy * dy + dz * dz) / WitnessResolver::kUnitsPerMeter;
                if (dist > 35.0f) continue;
                const char* rn = a->GetName();
                nearby.push_back({
                    WitnessResolver::FormatFormId(a->GetFormID()),
                    (rn && rn[0] != '\0') ? rn : "NPC",
                    dist,
                    a->IsDead()
                });
            }
        }
        std::sort(nearby.begin(), nearby.end(), [](const NearNpc& a, const NearNpc& b) {
            return a.dist < b.dist;
        });
        if (nearby.size() > 10) nearby.resize(10);

        std::ostringstream data;
        data << std::fixed << std::setprecision(1)
             << "{\"location_id\":\"" << EscapeJsonVal(locId)
             << "\",\"cell\":\"" << EscapeJsonVal(cellName)
             << "\",\"pos\":[" << pPos.x << "," << pPos.y << "," << pPos.z << "]"
             << ",\"god_mode\":" << (godMode ? "true" : "false")
             << ",\"weapon_drawn\":" << (weaponDrawn ? "true" : "false")
             << ",\"sneaking\":" << (sneaking ? "true" : "false")
             << ",\"nearby_npcs\":[";
        for (size_t i = 0; i < nearby.size(); ++i) {
            if (i > 0) data << ",";
            data << "{\"id\":\"" << EscapeJsonVal(nearby[i].id)
                 << "\",\"name\":\"" << EscapeJsonVal(nearby[i].name)
                 << "\",\"distance_m\":" << nearby[i].dist
                 << ",\"dead\":" << (nearby[i].dead ? "true" : "false") << "}";
        }
        data << "],\"book_menu_hook_installed\":" << (g_bookMenuHookInstalled ? "true" : "false");

        // Report all registered dynamic courier notes and whether they are in player inventory
        // or still in WICourierContainerRef (0x00039FB9), plus WICourierItemCount and BookMenu text.
        auto* courierContainer = RE::TESForm::LookupByID<RE::TESObjectREFR>(0x00039FB9);
        auto* courierItemCount = RE::TESForm::LookupByID<RE::TESGlobal>(0x00039FBB);
        auto* courierQuest = RE::TESForm::LookupByID<RE::TESQuest>(0x00039F82);
        auto* courierActor = RE::TESForm::LookupByID<RE::Actor>(0x00039FB7);
        std::string courierPkgId;
        bool courierAiEnabled = false;
        float courierDistM = -1.0f;
        if (courierActor) {
            courierAiEnabled = courierActor->IsAIEnabled();
            courierDistM = courierActor->GetPosition().GetDistance(pPos) / WitnessResolver::kUnitsPerMeter;
            if (auto* pkg = courierActor->GetCurrentPackage()) {
                courierPkgId = WitnessResolver::FormatFormId(pkg->GetFormID());
            }
        }
        auto* ui = RE::UI::GetSingleton();
        bool dialogueOpen = ui && ui->IsMenuOpen(RE::DialogueMenu::MENU_NAME);
        data << ",\"wicourier_item_count\":" << (courierItemCount ? static_cast<int>(courierItemCount->value) : -1)
             << ",\"wicourier_stage\":" << (courierQuest ? static_cast<int>(courierQuest->GetCurrentStageID()) : -1)
             << ",\"courier_package_id\":\"" << EscapeJsonVal(courierPkgId) << "\""
             << ",\"courier_ai_enabled\":" << (courierAiEnabled ? "true" : "false")
             << ",\"courier_distance_m\":" << courierDistM
             << ",\"dialogue_menu_open\":" << (dialogueOpen ? "true" : "false");

        std::vector<CustomNoteEntry> notesSnapshot;
        std::string lastBookId;
        std::string lastBookDesc;
        {
            std::lock_guard<std::mutex> lock(g_customBooksMutex);
            for (const auto& kv : g_customBooks) {
                notesSnapshot.push_back(kv.second);
            }
            lastBookId = g_lastOpenedBookFormId;
            lastBookDesc = g_lastOpenedBookDescription;
        }
        RE::TESObjectBOOK* deliveredBookToOpen = nullptr;
        data << ",\"courier_notes\":[";
        for (size_t i = 0; i < notesSnapshot.size(); ++i) {
            if (i > 0) data << ",";
            RE::FormID nfid = notesSnapshot[i].formId;
            int playerCount = 0;
            auto pInv = player->GetInventoryCounts([nfid](RE::TESBoundObject& obj) {
                return obj.GetFormID() == nfid;
            });
            for (const auto& kv : pInv) playerCount += kv.second;
            if (openLatestNote && playerCount > 0) {
                if (auto* b = RE::TESForm::LookupByID<RE::TESObjectBOOK>(nfid)) {
                    deliveredBookToOpen = b;
                }
            }

            int courierCount = 0;
            if (courierContainer) {
                auto cInv = courierContainer->GetInventoryCounts([nfid](RE::TESBoundObject& obj) {
                    return obj.GetFormID() == nfid;
                });
                for (const auto& kv : cInv) courierCount += kv.second;
            }

            data << "{\"form_id\":\"" << WitnessResolver::FormatFormId(nfid)
                 << "\",\"title\":\"" << EscapeJsonVal(notesSnapshot[i].title)
                 << "\",\"in_player_inventory\":" << playerCount
                 << ",\"in_courier_container\":" << courierCount
                 << ",\"registered_text_len\":" << notesSnapshot[i].text.size() << "}";
        }
        if (deliveredBookToOpen && ui && !ui->IsMenuOpen(RE::BookMenu::MENU_NAME)) {
            RE::BookMenu::OpenMenuFromBaseForm(deliveredBookToOpen);
        }
        bool screenshotSaved = false;
        if (!screenshotPath.empty()) {
            if (auto* renderer = RE::BSGraphics::Renderer::GetSingleton()) {
                renderer->Lock();
                renderer->SaveRenderTargetToFile(
                    RE::RENDER_TARGET::kFRAMEBUFFER,
                    screenshotPath.c_str(),
                    RE::BSGraphics::TextureFileFormat::kPNG);
                renderer->Unlock();
                screenshotSaved = true;
            }
        }
        data << "],\"screenshot_saved\":" << (screenshotSaved ? "true" : "false")
             << ",\"last_opened_book\":{\"form_id\":\"" << EscapeJsonVal(lastBookId)
             << "\",\"rendered_description\":\"" << EscapeJsonVal(lastBookDesc) << "\"}}";
        WriteExecLog("QueryGameState ok: loc=" + locId + " nearby=" + std::to_string(nearby.size()) +
                     " courier_notes=" + std::to_string(notesSnapshot.size()));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "query_game_state",
            true,
            "Queried live game state @ " + locId,
            data.str()
        );
    });
}

void GameCommandExecutor::ExecuteSpawnCustomItem(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string itemId = ExtractJsonString(json, "item_id");
    std::string baseFormHex = ExtractJsonString(json, "base_form_id");
    std::string customName = ExtractJsonString(json, "custom_name");
    std::string loreDesc = ExtractJsonString(json, "lore_description");
    std::string targetActorId = ExtractJsonString(json, "target_actor_id");
    std::string nearActorId = ExtractJsonString(json, "near_actor_id");
    bool noRandomEnchantment = ExtractJsonBool(json, "no_random_enchantment", false);
    bool supportsMarkTarget = ExtractJsonBool(json, "supports_mark_target", false);
    bool supportsHoldMic = ExtractJsonBool(json, "supports_hold_mic", false);
    std::string linkedActorId = ExtractJsonString(json, "linked_actor_id");
    float temperMult = static_cast<float>(ExtractJsonNumber(json, "temper_health_mult", 1.5));
    if (temperMult < 1.0f) temperMult = 1.0f;
    if (temperMult > 5.0f) temperMult = 5.0f;
    if (nearActorId.empty()) nearActorId = "player";
    if (customName.empty()) customName = "Legendary Relic";

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_custom_item", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, itemId, baseFormHex, customName, loreDesc, targetActorId, nearActorId, temperMult, noRandomEnchantment, supportsMarkTarget, supportsHoldMic, linkedActorId]() {
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        auto* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESBoundObject>(baseId) : nullptr;
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_custom_item", false, "Base item form not found: " + baseFormHex, "{}");
            return;
        }

        // Resolve target actor (inventory mode) or anchor actor (world spawn mode).
        // M69-2 (journal#1191): Use ResolveActorStrict so canonical BaseIDs (e.g. Farengar
        // 0x00013BBB -> live RefID 0x0001A67E) resolve to the live Actor* and spawn directly
        // into their inventory instead of falling back to world-floor spawn!
        RE::Actor* target = nullptr;
        if (!targetActorId.empty()) {
            target = ResolveActorStrict(targetActorId);
        }

        // M24-1 (#449) & M65-3: Pick a random combat weapon enchantment ONLY when `noRandomEnchantment` is false!
        RE::EnchantmentItem* chosenEnch = nullptr;
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!noRandomEnchantment && dataHandler && baseObj->IsWeapon()) {
            std::vector<RE::EnchantmentItem*> weaponEnchs;
            for (auto* ench : dataHandler->GetFormArray<RE::EnchantmentItem>()) {
                if (!ench || ench->effects.empty()) continue;
                if (ench->GetCastingType() == RE::MagicSystem::CastingType::kFireAndForget &&
                    ench->GetDelivery() == RE::MagicSystem::Delivery::kTouch) {
                    const char* ename = ench->GetName();
                    if (ename && ename[0] != '\0') {
                        weaponEnchs.push_back(ench);
                    }
                }
            }
            if (!weaponEnchs.empty()) {
                size_t h = std::hash<std::string>{}(itemId.empty() ? customName : itemId);
                chosenEnch = weaponEnchs[h % weaponEnchs.size()];
            }
        }

        // M24-1 (#452): When granting directly to an actor's inventory (e.g. player in Dragonsreach),
        // use `AddObjectToContainer` with a populated `ExtraDataList` instead of `CreateReferenceAtLocation`
        // + `PickUpObject` so it NEVER inherits owned-cell ownership or triggers vanilla theft/guard aggro!
        if (target) {
            auto* extraList = new RE::ExtraDataList();
            if (auto* textData = RE::BSExtraData::Create<RE::ExtraTextDisplayData>()) {
                textData->SetName(customName.c_str());
                extraList->Add(textData);
            }
            const float effectiveTemper = noRandomEnchantment ? 1.0f : (std::max)(temperMult, 1.65f);
            if (!noRandomEnchantment) {
                if (auto* extraHealth = RE::BSExtraData::Create<RE::ExtraHealth>()) {
                    extraHealth->health = effectiveTemper;
                    extraList->Add(extraHealth);
                }
            }
            if (chosenEnch) {
                if (auto* extraEnch = RE::BSExtraData::Create<RE::ExtraEnchantment>()) {
                    extraEnch->enchantment = chosenEnch;
                    extraEnch->charge = 1500;
                    extraEnch->removeOnUnequip = false;
                    extraList->Add(extraEnch);
                }
            }
            target->AddObjectToContainer(baseObj, extraList, 1, nullptr);
            if (!itemId.empty() && (supportsMarkTarget || supportsHoldMic)) {
                ArtifactRuntimeTracker::GetSingleton()->Register(TrackedArtifact{
                    itemId,
                    customName,
                    baseId,
                    supportsMarkTarget,
                    supportsHoldMic,
                    linkedActorId
                });
            }
            std::string targetHex = (target == RE::PlayerCharacter::GetSingleton())
                ? "player"
                : WitnessResolver::FormatFormId(target->GetFormID());
            std::string enchHex = chosenEnch ? WitnessResolver::FormatFormId(chosenEnch->GetFormID()) : "";
            WriteExecLog("SpawnCustomItem ok (direct inventory, zero theft): name='" + customName +
                "' base=" + baseFormHex + " temper=" + std::to_string(effectiveTemper) +
                " ench=" + enchHex + " target=" + targetHex);
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "spawn_custom_item",
                true,
                "Spawned legendary item '" + customName + "' (inventory @ " + targetHex + ")",
                "{\"mode\":\"inventory\",\"target_actor_id\":\"" + targetHex +
                "\",\"form_id\":\"" + EscapeJsonVal(baseFormHex) + "\",\"item_id\":\"" + EscapeJsonVal(itemId) +
                "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) +
                "\",\"custom_name\":\"" + EscapeJsonVal(customName) +
                "\",\"enchantment_form_id\":\"" + enchHex +
                "\",\"temper_health_mult\":" + std::to_string(effectiveTemper) + "}"
            );
            return;
        }

        // World spawn mode (deferred loot at location): create world ref with player ownership so
        // picking it up is never flagged as theft.
        auto* anchor = ResolveActorByIdOrPlayer(nearActorId);
        if (!anchor || !dataHandler || !anchor->GetParentCell()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_custom_item", false, "No valid anchor/cell for world custom item spawn", "{}");
            return;
        }

        const auto anchorPos = anchor->GetPosition();
        const float heading = anchor->GetAngleZ();
        const float distUnits = 1.2f * WitnessResolver::kUnitsPerMeter;
        RE::NiPoint3 pos{
            anchorPos.x + std::sin(heading) * distUnits,
            anchorPos.y + std::cos(heading) * distUnits,
            anchorPos.z + 35.0f
        };
        RE::NiPoint3 rot{ 0.0f, 0.0f, 0.0f };
        auto handle = dataHandler->CreateReferenceAtLocation(
            baseObj, pos, rot, anchor->GetParentCell(), anchor->GetWorldspace(),
            nullptr, nullptr, RE::ObjectRefHandle{}, false, false);
        auto refPtr = handle.get();
        auto* ref = refPtr.get();
        if (!ref) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_custom_item", false, "CreateReferenceAtLocation returned null for custom item", "{}");
            return;
        }

        ref->SetDisplayName(RE::BSFixedString(customName.c_str()), true);
        const float effectiveTemper = (std::max)(temperMult, 1.65f);
        if (auto* extraHealth = RE::BSExtraData::Create<RE::ExtraHealth>()) {
            extraHealth->health = effectiveTemper;
            ref->extraList.Add(extraHealth);
        }
        if (chosenEnch) {
            if (auto* extraEnch = RE::BSExtraData::Create<RE::ExtraEnchantment>()) {
                extraEnch->enchantment = chosenEnch;
                extraEnch->charge = 1500;
                extraEnch->removeOnUnequip = false;
                ref->extraList.Add(extraEnch);
            }
        }
        if (auto* player = RE::PlayerCharacter::GetSingleton()) {
            if (auto* own = RE::BSExtraData::Create<RE::ExtraOwnership>()) {
                own->owner = player->GetActorBase();
                ref->extraList.Add(own);
            }
        }

        std::string spawnedHex = WitnessResolver::FormatFormId(ref->GetFormID());
        std::string enchHex = chosenEnch ? WitnessResolver::FormatFormId(chosenEnch->GetFormID()) : "";
        WriteExecLog("SpawnCustomItem ok (world): name='" + customName + "' base=" + baseFormHex +
            " temper=" + std::to_string(effectiveTemper) + " ench=" + enchHex + " ref=" + spawnedHex);

        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_custom_item",
            true,
            "Spawned legendary item '" + customName + "' (world)",
            "{\"mode\":\"world\",\"target_actor_id\":\"world\",\"form_id\":\"" + spawnedHex +
            "\",\"item_id\":\"" + EscapeJsonVal(itemId) +
            "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) +
            "\",\"custom_name\":\"" + EscapeJsonVal(customName) +
            "\",\"enchantment_form_id\":\"" + enchHex +
            "\",\"temper_health_mult\":" + std::to_string(effectiveTemper) + "}"
        );
    });
}

void GameCommandExecutor::ExecuteSpawnSkirmish(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string encounterId = ExtractJsonString(json, "encounter_id");
    std::string sideAHex = ExtractJsonString(json, "side_a_base_form_id");
    std::string sideBHex = ExtractJsonString(json, "side_b_base_form_id");
    std::string sideALabel = ExtractJsonString(json, "side_a_label");
    std::string sideBLabel = ExtractJsonString(json, "side_b_label");
    std::string summary = ExtractJsonString(json, "summary");
    int sideACount = static_cast<int>(ExtractJsonNumber(json, "side_a_count", 2.0));
    int sideBCount = static_cast<int>(ExtractJsonNumber(json, "side_b_count", 2.0));
    float distMeters = static_cast<float>(ExtractJsonNumber(json, "distance_meters", 14.0));
    if (sideACount < 1) sideACount = 1;
    if (sideACount > 5) sideACount = 5;
    if (sideBCount < 1) sideBCount = 1;
    if (sideBCount > 5) sideBCount = 5;
    if (distMeters < 6.0f) distMeters = 6.0f;
    if (distMeters > 35.0f) distMeters = 35.0f;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_skirmish", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, encounterId, sideAHex, sideBHex, sideALabel, sideBLabel, summary, sideACount, sideBCount, distMeters]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!player || !dataHandler || !player->GetParentCell()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_skirmish", false, "Player or parent cell unavailable", "{}");
            return;
        }

        auto* baseA = ResolveSpawnableNpc(dataHandler, sideAHex, sideALabel);
        auto* baseB = ResolveSpawnableNpc(dataHandler, sideBHex, sideBLabel);
        if (!baseA || !baseB) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_skirmish", false,
                "Could not resolve skirmish base forms: A=" + sideAHex + " B=" + sideBHex, "{}");
            return;
        }

        auto* cell = player->GetParentCell();
        auto* world = player->GetWorldspace();

        // M38-3 (journal#701, #704): NEVER spawn hostile skirmishes inside interiors or peaceful
        // walled cities (Whiterun, Solitude, Windhelm, Riften, Markarth markets) right on top of
        // guards and civilians!
        const bool isInterior = cell->IsInteriorCell();
        std::string worldEdid = (world && world->GetFormEditorID()) ? world->GetFormEditorID() : "";
        std::string worldLower = worldEdid;
        std::transform(worldLower.begin(), worldLower.end(), worldLower.begin(), ::tolower);
        const bool isWalledCity =
            worldLower == "whiterunworld" ||
            worldLower == "solitudeworld" ||
            worldLower == "windhelmworld" ||
            worldLower == "riftenworld" ||
            worldLower == "markarthworld";
        if (isInterior || isWalledCity) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_skirmish", true,
                "Skipped skirmish inside peaceful city/interior (" + (worldEdid.empty() ? "interior" : worldEdid) + ")",
                "{\"skipped_peaceful_city\":true,\"world\":\"" + EscapeJsonVal(worldEdid) + "\"}");
            return;
        }

        const auto pPos = player->GetPosition();
        const float heading = player->GetAngleZ();
        const float fwdX = std::sin(heading);
        const float fwdY = std::cos(heading);
        const float rightX = std::cos(heading);
        const float rightY = -std::sin(heading);
        const float centerDist = distMeters * WitnessResolver::kUnitsPerMeter;
        const float flankOffset = 4.0f * WitnessResolver::kUnitsPerMeter;

        std::vector<RE::Actor*> squadA;
        std::vector<RE::Actor*> squadB;
        std::vector<std::string> idsA;
        std::vector<std::string> idsB;

        auto spawnSquad = [&](RE::TESBoundObject* baseObj, int count, float sideSign,
                              const std::string& label, std::vector<RE::Actor*>& actors,
                              std::vector<std::string>& ids) {
            for (int i = 0; i < count; ++i) {
                float spread = (static_cast<float>(i) - 0.5f * static_cast<float>(count - 1)) * 1.8f * WitnessResolver::kUnitsPerMeter;
                RE::NiPoint3 pos{
                    pPos.x + fwdX * (centerDist + spread) + rightX * (sideSign * flankOffset),
                    pPos.y + fwdY * (centerDist + spread) + rightY * (sideSign * flankOffset),
                    pPos.z + 20.0f
                };
                RE::NiPoint3 rot{ 0.0f, 0.0f, heading + (sideSign > 0.0f ? -1.57f : 1.57f) };
                auto handle = dataHandler->CreateReferenceAtLocation(
                    baseObj, pos, rot, cell, world, nullptr, nullptr, RE::ObjectRefHandle{}, false, false);
                if (auto refPtr = handle.get(); auto* ref = refPtr.get()) {
                    ref->MoveToNearestNavmesh();
                    if (!label.empty()) {
                        ref->SetDisplayName(RE::BSFixedString(label.c_str()), true);
                    }
                    if (auto* actor = ref->As<RE::Actor>()) {
                        // M38-3: Ensure newly spawned combatant is enabled with 3D mesh loaded!
                        actor->Enable(false);
                        actor->Load3D(false);
                        actors.push_back(actor);
                    }
                    ids.push_back(WitnessResolver::FormatFormId(ref->GetFormID()));
                }
            }
        };

        spawnSquad(baseA, sideACount, -1.0f, sideALabel, squadA, idsA);
        spawnSquad(baseB, sideBCount, 1.0f, sideBLabel, squadB, idsB);

        if (squadA.empty() || squadB.empty()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_skirmish", false, "Failed to spawn both skirmish squads", "{}");
            return;
        }

        // Initiate mutual live combat between opposing squads so battle erupts organically!
        for (size_t i = 0; i < squadA.size(); ++i) {
            squadA[i]->StartCombat(squadB[i % squadB.size()]);
        }
        for (size_t i = 0; i < squadB.size(); ++i) {
            squadB[i]->StartCombat(squadA[i % squadA.size()]);
        }

        std::string hudMsg = "[SKIRMISH] " + (summary.empty()
            ? ((sideALabel.empty() ? "Squad A" : sideALabel) + " vs " + (sideBLabel.empty() ? "Squad B" : sideBLabel))
            : summary);
        RE::SendHUDMessage::ShowHUDMessage(hudMsg.c_str());

        std::ostringstream data;
        data << "{\"encounter_id\":\"" << EscapeJsonVal(encounterId) << "\",\"side_a_ids\":[";
        for (size_t i = 0; i < idsA.size(); ++i) {
            if (i > 0) data << ",";
            data << "\"" << idsA[i] << "\"";
        }
        data << "],\"side_b_ids\":[";
        for (size_t i = 0; i < idsB.size(); ++i) {
            if (i > 0) data << ",";
            data << "\"" << idsB[i] << "\"";
        }
        data << "]}";

        WriteExecLog("SpawnSkirmish ok: " + hudMsg + " A=" + std::to_string(idsA.size()) + " B=" + std::to_string(idsB.size()));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_skirmish",
            true,
            "Spawned skirmish (" + std::to_string(idsA.size()) + " vs " + std::to_string(idsB.size()) + ")",
            data.str()
        );
    });
}

// ---------------------------------------------------------------------------
// M24-5 (#460, #462, #463): Native Skyrim Quest Journal Slots (SkyrimAIVoiceMod.esp),
// Vanilla Spell/Shout/Skill/Perk Rewards & Activate-to-Follow Herding Handles
// ---------------------------------------------------------------------------

namespace {
    int ExtractJsonInt(const std::string& json, const std::string& key, int defaultVal) {
        std::string needle = "\"" + key + "\":";
        auto pos = json.find(needle);
        if (pos == std::string::npos) return defaultVal;
        pos += needle.size();
        while (pos < json.size() && (json[pos] == ' ' || json[pos] == '\t')) ++pos;
        if (pos >= json.size()) return defaultVal;
        try {
            return std::stoi(json.substr(pos));
        } catch (...) {
            return defaultVal;
        }
    }

    struct HerdingTargetState {
        std::string actorId;
        std::string actorName;
        std::string destinationLocationId;
        bool following{ false };
        bool activateToFollow{ true };
    };

    std::mutex g_herdingMutex;
    std::unordered_map<uint32_t, HerdingTargetState> g_herdingByFormId;
    std::vector<HerdingTargetState> g_herdingByName;

    RE::TESQuest* LookupNativeQuestSlot(int slotIndex) {
        if (slotIndex < 0 || slotIndex >= 16) slotIndex = 0;
        auto* dh = RE::TESDataHandler::GetSingleton();
        if (!dh) return nullptr;
        RE::FormID localId = 0x00000800u + static_cast<RE::FormID>(slotIndex);
        return dh->LookupForm<RE::TESQuest>(localId, "SkyrimAIVoiceMod.esp");
    }

    std::string NativeQuestSlotEditorId(RE::TESQuest* quest, int slotIndex) {
        if (quest) {
            if (const char* edid = quest->GetFormEditorID(); edid && edid[0] != '\0') {
                return std::string(edid);
            }
        }
        int clamped = (std::max)(0, (std::min)(slotIndex, 15));
        char buf[32];
        std::snprintf(buf, sizeof(buf), "SkyrimAI_QuestSlot_%02d", clamped);
        return std::string(buf);
    }

    RE::ActorValue MapSkyrimSkillName(const std::string& name) {
        std::string lower = name;
        std::transform(lower.begin(), lower.end(), lower.begin(), ::tolower);
        if (lower == "onehanded") return RE::ActorValue::kOneHanded;
        if (lower == "twohanded") return RE::ActorValue::kTwoHanded;
        if (lower == "archery") return RE::ActorValue::kArchery;
        if (lower == "block") return RE::ActorValue::kBlock;
        if (lower == "smithing") return RE::ActorValue::kSmithing;
        if (lower == "heavyarmor") return RE::ActorValue::kHeavyArmor;
        if (lower == "lightarmor") return RE::ActorValue::kLightArmor;
        if (lower == "pickpocket") return RE::ActorValue::kPickpocket;
        if (lower == "lockpicking") return RE::ActorValue::kLockpicking;
        if (lower == "sneak") return RE::ActorValue::kSneak;
        if (lower == "alchemy") return RE::ActorValue::kAlchemy;
        if (lower == "speech") return RE::ActorValue::kSpeech;
        if (lower == "alteration") return RE::ActorValue::kAlteration;
        if (lower == "conjuration") return RE::ActorValue::kConjuration;
        if (lower == "destruction") return RE::ActorValue::kDestruction;
        if (lower == "illusion") return RE::ActorValue::kIllusion;
        if (lower == "restoration") return RE::ActorValue::kRestoration;
        if (lower == "enchanting") return RE::ActorValue::kEnchanting;
        return RE::ActorValue::kSpeech;
    }
}

void GameCommandExecutor::ExecuteBindNativeQuestSlot(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string questId = ExtractJsonString(json, "quest_id");
    std::string title = ExtractJsonString(json, "title");
    std::string objectiveText = ExtractJsonString(json, "objective_text");
    std::string targetLoc = ExtractJsonString(json, "target_location_id");
    int slotIdx = ExtractJsonInt(json, "slot_index", 0);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, questId, title, objectiveText, targetLoc, slotIdx]() {
        auto* quest = LookupNativeQuestSlot(slotIdx);
        if (!quest) {
            WriteExecLog("BindNativeQuestSlot: SkyrimAIVoiceMod.esp slot " + std::to_string(slotIdx) + " not loaded");
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "bind_native_quest_slot", false,
                "SkyrimAIVoiceMod.esp slot not loaded", "{}");
            return;
        }
        std::string edid = NativeQuestSlotEditorId(quest, slotIdx);
        if (quest->IsEnabled() || quest->IsRunning()) {
            quest->Stop();
        }
        quest->Reset();
        if (!title.empty()) {
            quest->SetFullName(title.c_str());
        }
        for (auto* obj : quest->objectives) {
            if (!obj) continue;
            if (obj->index == 10) {
                if (!objectiveText.empty()) {
                    obj->displayText = objectiveText.c_str();
                }
            } else {
                obj->state = RE::QUEST_OBJECTIVE_STATE::kDormant;
            }
        }
        // M35-4 (#652, #655): Start quest & set stage 10 FIRST, then invoke native
        // SetObjectiveDisplayed and set kActive | kDisplayedInHUD so Skyrim genuinely
        // registers the quest in Menu -> Quests with its native Quest Started fanfare.
        quest->SetEnabled(true);
        quest->Start();
        quest->SetStage(10);
        if (auto* player = RE::PlayerCharacter::GetSingleton()) {
            RunConsoleScriptOnPlayer(player, "SetStage " + edid + " 10");
            RunConsoleScriptOnPlayer(player, "SetObjectiveDisplayed " + edid + " 10 1");
        }
        bool obj10Displayed = false;
        for (auto* obj : quest->objectives) {
            if (!obj) continue;
            if (obj->index == 10) {
                if (!objectiveText.empty()) {
                    obj->displayText = objectiveText.c_str();
                }
                obj->state = RE::QUEST_OBJECTIVE_STATE::kDisplayed;
                obj10Displayed = (obj->state == RE::QUEST_OBJECTIVE_STATE::kDisplayed);
            }
        }
        quest->data.flags.set(RE::QuestFlag::kActive, RE::QuestFlag::kDisplayedInHUD);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestFlags);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestObjectives);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestStages);

        bool isRunning = quest->IsRunning();
        bool isEnabled = quest->IsEnabled();
        bool isActive = quest->IsActive();
        std::uint16_t curStage = quest->GetCurrentStageID();
        WriteExecLog(
            "BindNativeQuestSlot: bound '" + title + "' to slot " + std::to_string(slotIdx) +
            " (" + edid + ") running=" + (isRunning ? "1" : "0") +
            " enabled=" + (isEnabled ? "1" : "0") +
            " active=" + (isActive ? "1" : "0") +
            " stage=" + std::to_string(curStage) +
            " obj10=" + (obj10Displayed ? "1" : "0"));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "bind_native_quest_slot", true,
            "Bound native quest slot " + std::to_string(slotIdx),
            "{\"quest_id\":\"" + EscapeJsonVal(questId) +
            "\",\"slot_index\":" + std::to_string(slotIdx) +
            ",\"edid\":\"" + EscapeJsonVal(edid) +
            "\",\"is_running\":" + (isRunning ? "true" : "false") +
            ",\"is_enabled\":" + (isEnabled ? "true" : "false") +
            ",\"is_active\":" + (isActive ? "true" : "false") +
            ",\"current_stage\":" + std::to_string(curStage) +
            ",\"obj10_displayed\":" + (obj10Displayed ? "true" : "false") + "}");
    });
}

void GameCommandExecutor::ExecuteAdvanceNativeQuestSlot(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string questId = ExtractJsonString(json, "quest_id");
    std::string objectiveText = ExtractJsonString(json, "objective_text");
    int slotIdx = ExtractJsonInt(json, "slot_index", 0);
    int stageIdx = ExtractJsonInt(json, "stage_index", 20);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, questId, objectiveText, slotIdx, stageIdx]() {
        auto* quest = LookupNativeQuestSlot(slotIdx);
        if (!quest) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "advance_native_quest_slot", false, "Quest slot not loaded", "{}");
            return;
        }
        std::string edid = NativeQuestSlotEditorId(quest, slotIdx);
        std::uint16_t clampedStage = static_cast<std::uint16_t>((std::max)(10, (std::min)(stageIdx, 50)));
        if (!quest->IsEnabled() || !quest->IsRunning()) {
            quest->SetEnabled(true);
            quest->Start();
        }
        std::vector<std::uint16_t> prevDisplayed;
        for (auto* obj : quest->objectives) {
            if (!obj) continue;
            if (obj->index < clampedStage && obj->state == RE::QUEST_OBJECTIVE_STATE::kDisplayed) {
                prevDisplayed.push_back(obj->index);
                obj->state = RE::QUEST_OBJECTIVE_STATE::kCompleted;
            } else if (obj->index == clampedStage && !objectiveText.empty()) {
                obj->displayText = objectiveText.c_str();
            }
        }
        quest->SetStage(clampedStage);
        if (auto* player = RE::PlayerCharacter::GetSingleton()) {
            for (std::uint16_t prev : prevDisplayed) {
                RunConsoleScriptOnPlayer(player, "SetObjectiveCompleted " + edid + " " + std::to_string(prev) + " 1");
            }
            RunConsoleScriptOnPlayer(player, "SetStage " + edid + " " + std::to_string(clampedStage));
            RunConsoleScriptOnPlayer(player, "SetObjectiveDisplayed " + edid + " " + std::to_string(clampedStage) + " 1");
        }
        bool stageObjDisplayed = false;
        for (auto* obj : quest->objectives) {
            if (!obj) continue;
            if (obj->index == clampedStage) {
                if (!objectiveText.empty()) {
                    obj->displayText = objectiveText.c_str();
                }
                obj->state = RE::QUEST_OBJECTIVE_STATE::kDisplayed;
                stageObjDisplayed = (obj->state == RE::QUEST_OBJECTIVE_STATE::kDisplayed);
            }
        }
        quest->data.flags.set(RE::QuestFlag::kActive, RE::QuestFlag::kDisplayedInHUD);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestFlags);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestObjectives);
        quest->AddChange(RE::TESQuest::ChangeFlags::kQuestStages);

        WriteExecLog(
            "AdvanceNativeQuestSlot: slot " + std::to_string(slotIdx) + " (" + edid + ") -> stage " +
            std::to_string(clampedStage) + " active=" + (quest->IsActive() ? "1" : "0") +
            " displayed=" + (stageObjDisplayed ? "1" : "0"));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "advance_native_quest_slot", true,
            "Advanced slot " + std::to_string(slotIdx) + " to stage " + std::to_string(clampedStage),
            "{\"quest_id\":\"" + EscapeJsonVal(questId) +
            "\",\"slot_index\":" + std::to_string(slotIdx) +
            ",\"edid\":\"" + EscapeJsonVal(edid) +
            "\",\"stage_index\":" + std::to_string(clampedStage) +
            ",\"is_running\":" + (quest->IsRunning() ? "true" : "false") +
            ",\"is_active\":" + (quest->IsActive() ? "true" : "false") +
            ",\"objective_displayed\":" + (stageObjDisplayed ? "true" : "false") + "}");
    });
}

void GameCommandExecutor::ExecuteCompleteNativeQuestSlot(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string questId = ExtractJsonString(json, "quest_id");
    int slotIdx = ExtractJsonInt(json, "slot_index", 0);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, questId, slotIdx]() {
        auto* quest = LookupNativeQuestSlot(slotIdx);
        if (!quest) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "complete_native_quest_slot", false, "Quest slot not loaded", "{}");
            return;
        }
        for (auto* obj : quest->objectives) {
            if (obj && obj->state == RE::QUEST_OBJECTIVE_STATE::kDisplayed) {
                obj->state = RE::QUEST_OBJECTIVE_STATE::kCompleted;
            }
        }
        quest->SetStage(100);
        quest->Stop();
        WriteExecLog("CompleteNativeQuestSlot: completed slot " + std::to_string(slotIdx));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "complete_native_quest_slot", true,
            "Completed native quest slot " + std::to_string(slotIdx),
            "{\"quest_id\":\"" + EscapeJsonVal(questId) + "\",\"slot_index\":" + std::to_string(slotIdx) + "}");
    });
}

void GameCommandExecutor::ExecuteFailNativeQuestSlot(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string questId = ExtractJsonString(json, "quest_id");
    int slotIdx = ExtractJsonInt(json, "slot_index", 0);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, questId, slotIdx]() {
        auto* quest = LookupNativeQuestSlot(slotIdx);
        if (!quest) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "fail_native_quest_slot", false, "Quest slot not loaded", "{}");
            return;
        }
        for (auto* obj : quest->objectives) {
            if (obj && obj->state == RE::QUEST_OBJECTIVE_STATE::kDisplayed) {
                obj->state = RE::QUEST_OBJECTIVE_STATE::kFailed;
            }
        }
        quest->SetStage(200);
        quest->Stop();
        WriteExecLog("FailNativeQuestSlot: failed slot " + std::to_string(slotIdx));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "fail_native_quest_slot", true,
            "Failed native quest slot " + std::to_string(slotIdx),
            "{\"quest_id\":\"" + EscapeJsonVal(questId) + "\",\"slot_index\":" + std::to_string(slotIdx) + "}");
    });
}

void GameCommandExecutor::ExecuteGrantSpell(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string formHex = ExtractJsonString(json, "spell_form_id");
    std::string spellName = ExtractJsonString(json, "spell_name");

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, formHex, spellName]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        RE::FormID fid = ParseHexFormId(formHex);
        auto* spell = fid ? RE::TESForm::LookupByID<RE::SpellItem>(fid) : nullptr;
        if (!player || !spell) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "grant_spell", false, "Spell FormID not found: " + formHex, "{}");
            return;
        }
        player->AddSpell(spell);
        std::string label = spellName.empty() ? (spell->GetName() ? spell->GetName() : formHex) : spellName;
        std::string toast = "Learned Spell: " + label;
        RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
        WriteExecLog("GrantSpell ok: " + label + " (" + formHex + ")");
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "grant_spell", true, toast,
            "{\"spell_form_id\":\"" + EscapeJsonVal(formHex) + "\",\"spell_name\":\"" + EscapeJsonVal(label) + "\"}");
    });
}

void GameCommandExecutor::ExecuteGrantShout(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string formHex = ExtractJsonString(json, "shout_form_id");
    std::string shoutName = ExtractJsonString(json, "shout_name");
    int unlockWords = ExtractJsonInt(json, "unlock_words", 1);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, formHex, shoutName, unlockWords]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        RE::FormID fid = ParseHexFormId(formHex);
        auto* shout = fid ? RE::TESForm::LookupByID<RE::TESShout>(fid) : nullptr;
        if (!player || !shout) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "grant_shout", false, "Shout FormID not found: " + formHex, "{}");
            return;
        }
        player->AddShout(shout);
        int count = (std::max)(1, (std::min)(unlockWords, 3));
        for (int i = 0; i < count; ++i) {
            if (auto* word = shout->variations[i].word) {
                player->UnlockWord(word);
            }
        }
        std::string label = shoutName.empty() ? (shout->GetName() ? shout->GetName() : formHex) : shoutName;
        std::string toast = "Word of Power Learned: " + label;
        RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
        WriteExecLog("GrantShout ok: " + label + " words=" + std::to_string(count));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "grant_shout", true, toast,
            "{\"shout_form_id\":\"" + EscapeJsonVal(formHex) + "\",\"unlock_words\":" + std::to_string(count) + "}");
    });
}

void GameCommandExecutor::ExecuteGrantSkillXp(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string skillName = ExtractJsonString(json, "skill_name");
    float xp = static_cast<float>(ExtractJsonInt(json, "xp_amount", 100));

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, skillName, xp]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "grant_skill_xp", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        RE::ActorValue av = MapSkyrimSkillName(skillName);
        player->AddSkillExperience(av, xp);
        std::string toast = skillName + " experience gained (+" + std::to_string(static_cast<int>(xp)) + " XP)";
        RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
        WriteExecLog("GrantSkillXp ok: " + toast);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "grant_skill_xp", true, toast,
            "{\"skill_name\":\"" + EscapeJsonVal(skillName) + "\",\"xp_amount\":" + std::to_string(static_cast<int>(xp)) + "}");
    });
}

void GameCommandExecutor::ExecuteGrantPerkPoints(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    int count = (std::max)(1, (std::min)(ExtractJsonInt(json, "count", 1), 5));

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, count]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "grant_perk_points", false, "PlayerCharacter unavailable", "{}");
            return;
        }
        auto& rt = player->GetPlayerRuntimeData();
        rt.perkCount = static_cast<std::uint8_t>((std::min)(255, static_cast<int>(rt.perkCount) + count));
        std::string toast = "Gained " + std::to_string(count) + " Perk Point(s)!";
        RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
        WriteExecLog("GrantPerkPoints ok: +" + std::to_string(count));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "grant_perk_points", true, toast,
            "{\"count\":" + std::to_string(count) + "}");
    });
}

void GameCommandExecutor::ExecuteSetFollowPlayer(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string actorId = ExtractJsonString(json, "actor_id");
    std::string actorName = ExtractJsonString(json, "actor_name");
    std::string destLoc = ExtractJsonString(json, "destination_location_id");
    bool enable = json.find("\"enable\":false") == std::string::npos;
    bool activateToFollow = json.find("\"activate_to_follow\":false") == std::string::npos;
    bool combatAlly = json.find("\"combat_ally\":false") == std::string::npos;

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) return;
    taskIfc->AddTask([reqId, actorId, actorName, destLoc, enable, activateToFollow, combatAlly]() {
        RE::Actor* actor = ResolveActorStrict(actorId);
        RE::FormID fid = actor ? actor->GetFormID() : ParseHexFormId(actorId);
        {
            std::lock_guard<std::mutex> lock(g_herdingMutex);
            if (enable) {
                HerdingTargetState st{ actorId, actorName, destLoc, !activateToFollow, activateToFollow };
                if (fid != 0) {
                    g_herdingByFormId[fid] = st;
                } else {
                    g_herdingByName.push_back(st);
                }
            } else {
                if (fid != 0) {
                    g_herdingByFormId.erase(fid);
                }
                g_herdingByName.erase(
                    std::remove_if(g_herdingByName.begin(), g_herdingByName.end(),
                        [&](const HerdingTargetState& entry) {
                            return entry.actorId == actorId ||
                                   (!actorName.empty() && entry.actorName == actorName);
                        }),
                    g_herdingByName.end());
            }
        }
        if (actor && !activateToFollow) {
            constexpr RE::FormID kPlayerFactionId = 0x00000DB1;          // Skyrim.esm PlayerFaction
            constexpr RE::FormID kCurrentFollowerFactionId = 0x0005C84E; // Skyrim.esm CurrentFollowerFaction
            auto* playerFaction = RE::TESForm::LookupByID<RE::TESFaction>(kPlayerFactionId);
            auto* followerFaction = RE::TESForm::LookupByID<RE::TESFaction>(kCurrentFollowerFactionId);
            if (enable) {
                actor->GetActorRuntimeData().boolBits.set(RE::Actor::BOOL_BITS::kPlayerTeammate);
                if (combatAlly) {
                    if (playerFaction) {
                        actor->AddToFaction(playerFaction, 0);
                    }
                    if (followerFaction) {
                        actor->AddToFaction(followerFaction, 0);
                    }
                }
            } else {
                actor->GetActorRuntimeData().boolBits.reset(RE::Actor::BOOL_BITS::kPlayerTeammate);
                if (followerFaction) {
                    actor->RemoveFromFaction(followerFaction);
                }
                if (playerFaction) {
                    actor->RemoveFromFaction(playerFaction);
                }
            }
            actor->EvaluatePackage(false, false);
        }
        const bool resolved = (actor != nullptr);
        std::string resolvedHex;
        if (actor) {
            char hexBuf[16];
            std::snprintf(hexBuf, sizeof(hexBuf), "0x%08X", static_cast<uint32_t>(actor->GetFormID()));
            resolvedHex = hexBuf;
        }
        std::string toast = activateToFollow
            ? ("Activate " + actorName + " to lead them to " + destLoc + ".")
            : (actorName + (enable ? " is now following you." : " stopped following you."));
        if (resolved || activateToFollow) {
            RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
        }
        WriteExecLog(
            "SetFollowPlayer: " + actorName + " id=" + actorId +
            " resolvedRef=" + resolvedHex +
            " enable=" + (enable ? "true" : "false") +
            " combatAlly=" + (combatAlly ? "true" : "false") +
            " dest=" + destLoc);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_follow_player", resolved || activateToFollow,
            resolved || activateToFollow ? toast : ("actor_not_found: " + actorId),
            "{\"actor_id\":\"" + EscapeJsonVal(actorId) +
            "\",\"resolved_ref_id\":\"" + EscapeJsonVal(resolvedHex) +
            "\",\"enable\":" + (enable ? "true" : "false") +
            ",\"combat_ally\":" + (combatAlly ? "true" : "false") +
            ",\"activate_to_follow\":" + (activateToFollow ? "true" : "false") + "}");
    });
}

bool GameCommandExecutor::HandleActorActivatedForHerding(uint32_t targetFormId, const std::string& targetName) {
    HerdingTargetState matched;
    bool found = false;
    {
        std::lock_guard<std::mutex> lock(g_herdingMutex);
        auto it = g_herdingByFormId.find(targetFormId);
        if (it != g_herdingByFormId.end() && it->second.activateToFollow) {
            it->second.following = !it->second.following;
            matched = it->second;
            found = true;
        } else if (!targetName.empty()) {
            for (auto& entry : g_herdingByName) {
                if (entry.activateToFollow &&
                    (targetName.find(entry.actorName) != std::string::npos ||
                     entry.actorName.find(targetName) != std::string::npos)) {
                    entry.following = !entry.following;
                    matched = entry;
                    g_herdingByFormId[targetFormId] = entry;
                    found = true;
                    break;
                }
            }
        }
    }
    if (!found) return false;

    if (auto* actor = RE::TESForm::LookupByID<RE::Actor>(targetFormId)) {
        if (matched.following) {
            actor->GetActorRuntimeData().boolBits.set(RE::Actor::BOOL_BITS::kPlayerTeammate);
        } else {
            actor->GetActorRuntimeData().boolBits.reset(RE::Actor::BOOL_BITS::kPlayerTeammate);
        }
        actor->EvaluatePackage(false, false);
    }
    std::string toast = matched.actorName + (matched.following ? " is now following you." : " is waiting here.");
    RE::SendHUDMessage::ShowHUDMessage(toast.c_str());
    WriteExecLog("Herding toggled via Activate: " + toast);
    return true;
}

// ---------------------------------------------------------------------------
// M29-1 (journal#488): Orchestrator-Spawned Branching Dialogue NPCs
// ---------------------------------------------------------------------------
namespace {
    struct BranchChoiceData {
        std::string choiceId;
        std::string playerLabel;
        std::string nextNodeId;
        std::string questHookId;
    };

    struct BranchNodeData {
        std::string nodeId;
        std::string speakerText;
        std::vector<BranchChoiceData> choices;
    };

    struct BranchingNpcState {
        std::string treeId;
        std::string npcName;
        std::string rootNodeId;
        std::unordered_map<std::string, BranchNodeData> nodes;
    };

    std::mutex g_branchingMutex;
    std::unordered_map<uint32_t, BranchingNpcState> g_branchingByFormId;
    std::unordered_map<std::string, BranchingNpcState> g_branchingByName;

    // Lightweight JSON object-array parser for `"nodes":[{...}]` and `"choices":[{...}]`.
    std::vector<std::string> SplitTopLevelObjects(const std::string& arrSlice) {
        std::vector<std::string> out;
        int depth = 0;
        bool inStr = false;
        size_t objStart = std::string::npos;
        for (size_t i = 0; i < arrSlice.size(); ++i) {
            char c = arrSlice[i];
            if (c == '\\' && inStr && i + 1 < arrSlice.size()) {
                ++i;
                continue;
            }
            if (c == '"') {
                inStr = !inStr;
                continue;
            }
            if (inStr) continue;
            if (c == '{') {
                if (depth == 0) objStart = i;
                ++depth;
            } else if (c == '}') {
                --depth;
                if (depth == 0 && objStart != std::string::npos) {
                    out.push_back(arrSlice.substr(objStart, i - objStart + 1));
                    objStart = std::string::npos;
                }
            }
        }
        return out;
    }

    std::string ExtractJsonArraySlice(const std::string& json, const std::string& key) {
        std::string needle = "\"" + key + "\"";
        size_t pos = json.find(needle);
        if (pos == std::string::npos) return {};
        size_t bracket = json.find('[', pos + needle.size());
        if (bracket == std::string::npos) return {};
        int depth = 0;
        bool inStr = false;
        for (size_t i = bracket; i < json.size(); ++i) {
            char c = json[i];
            if (c == '\\' && inStr && i + 1 < json.size()) {
                ++i;
                continue;
            }
            if (c == '"') {
                inStr = !inStr;
                continue;
            }
            if (inStr) continue;
            if (c == '[') ++depth;
            else if (c == ']') {
                --depth;
                if (depth == 0) {
                    return json.substr(bracket + 1, i - bracket - 1);
                }
            }
        }
        return {};
    }

    void ShowBranchingNodeDialog(uint32_t npcFormId, const BranchingNpcState& state, const std::string& nodeId);

    class BranchingDialogueCallback final : public RE::IMessageBoxCallback {
    public:
        BranchingDialogueCallback(uint32_t npcFormId, BranchingNpcState state, BranchNodeData node)
            : npcFormId_(npcFormId), state_(std::move(state)), node_(std::move(node)) {}

        void operator()(std::uint8_t a_button) override {
            if (a_button >= node_.choices.size()) {
                return;
            }
            const auto& chosen = node_.choices[a_button];
            std::ostringstream fidHex;
            fidHex << "0x" << std::uppercase << std::hex << std::setw(8) << std::setfill('0') << npcFormId_;
            double gt = 0.0;
            if (auto* cal = RE::Calendar::GetSingleton()) {
                gt = static_cast<double>(cal->GetHoursPassed());
            }
            SidecarClient::GetSingleton()->SendBranchingChoiceSelected(
                fidHex.str(), state_.treeId, node_.nodeId, chosen.choiceId, chosen.questHookId, gt);

            if (!chosen.nextNodeId.empty() && state_.nodes.count(chosen.nextNodeId)) {
                auto* taskIfc = SKSE::GetTaskInterface();
                if (taskIfc) {
                    uint32_t fid = npcFormId_;
                    BranchingNpcState st = state_;
                    std::string nextId = chosen.nextNodeId;
                    taskIfc->AddTask([fid, st, nextId]() {
                        ShowBranchingNodeDialog(fid, st, nextId);
                    });
                }
            }
        }

    private:
        uint32_t npcFormId_;
        BranchingNpcState state_;
        BranchNodeData node_;
    };

    void ShowBranchingNodeDialog(uint32_t npcFormId, const BranchingNpcState& state, const std::string& nodeId) {
        auto it = state.nodes.find(nodeId);
        if (it == state.nodes.end()) return;
        const auto& node = it->second;

        auto* msgData = RE::UIMessageDataFactory::Create<RE::MessageBoxData>();
        if (!msgData) return;

        std::string prompt = state.npcName + ":\n\"" + node.speakerText + "\"";
        msgData->bodyText = prompt.c_str();
        for (const auto& ch : node.choices) {
            msgData->buttonText.push_back(RE::BSString(ch.playerLabel.c_str()));
        }
        if (msgData->buttonText.empty()) {
            msgData->buttonText.push_back(RE::BSString("Farewell."));
        }
        msgData->cancelButtonIndex = static_cast<std::int32_t>(msgData->buttonText.size() - 1);
        msgData->isCancellable = true;
        msgData->useHtml = false;
        msgData->verticalButtons = true;
        msgData->callback = RE::make_smart<BranchingDialogueCallback>(npcFormId, state, node);
        RE::MessageBoxMenu::QueueMessage(msgData);
    }
}

void GameCommandExecutor::ExecuteSpawnBranchingNpc(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string baseFormHex = ExtractJsonString(json, "base_form_id");
    float distMeters = static_cast<float>(ExtractJsonNumber(json, "out_of_sight_distance_m", 32.0));
    if (distMeters < 24.0f) distMeters = 24.0f;
    if (distMeters > 50.0f) distMeters = 50.0f;

    BranchingNpcState state;
    state.treeId = ExtractJsonString(json, "tree_id");
    state.npcName = npcName.empty() ? "Traveler" : npcName;
    state.rootNodeId = ExtractJsonString(json, "root_node_id");
    if (state.rootNodeId.empty()) state.rootNodeId = "root";

    std::string nodesArr = ExtractJsonArraySlice(json, "nodes");
    for (const auto& nodeObj : SplitTopLevelObjects(nodesArr)) {
        BranchNodeData nd;
        nd.nodeId = ExtractJsonString(nodeObj, "node_id");
        nd.speakerText = ExtractJsonString(nodeObj, "speaker_text");
        std::string choicesArr = ExtractJsonArraySlice(nodeObj, "choices");
        for (const auto& chObj : SplitTopLevelObjects(choicesArr)) {
            BranchChoiceData ch;
            ch.choiceId = ExtractJsonString(chObj, "choice_id");
            ch.playerLabel = ExtractJsonString(chObj, "player_label");
            ch.nextNodeId = ExtractJsonString(chObj, "next_node_id");
            ch.questHookId = ExtractJsonString(chObj, "quest_hook_id");
            if (!ch.choiceId.empty()) {
                nd.choices.push_back(std::move(ch));
            }
        }
        if (!nd.nodeId.empty()) {
            state.nodes[nd.nodeId] = std::move(nd);
        }
    }

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "spawn_branching_npc", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, baseFormHex, distMeters, state]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!player || !dataHandler || !player->GetParentCell()) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_branching_npc", false, "Player or cell unavailable", "{}");
            return;
        }
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        RE::TESBoundObject* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESNPC>(baseId) : nullptr;
        if (!baseObj) {
            baseObj = ResolveSpawnableNpc(dataHandler, baseFormHex, state.npcName);
        }
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_branching_npc", false, "Base NPC form not found: " + baseFormHex, "{}");
            return;
        }

        // Spawn out of the player's forward FOV cone (~149 deg behind/off-angle) so there is zero pop-in.
        const auto playerPos = player->GetPosition();
        const float spawnAngle = player->GetAngleZ() + 2.60f;
        const float distUnits = distMeters * WitnessResolver::kUnitsPerMeter;
        RE::NiPoint3 pos{
            playerPos.x + std::sin(spawnAngle) * distUnits,
            playerPos.y + std::cos(spawnAngle) * distUnits,
            playerPos.z + 16.0f
        };
        RE::NiPoint3 rot{ 0.0f, 0.0f, player->GetAngleZ() };
        auto handle = dataHandler->CreateReferenceAtLocation(
            baseObj, pos, rot, player->GetParentCell(), player->GetWorldspace(),
            nullptr, nullptr, RE::ObjectRefHandle{}, false, false);
        if (auto refPtr = handle.get(); auto* ref = refPtr.get()) {
            ref->MoveToNearestNavmesh();
            ref->SetDisplayName(RE::BSFixedString(state.npcName.c_str()), true);
            if (auto* actor = ref->As<RE::Actor>()) {
                actor->GetActorRuntimeData().boolFlags.reset(RE::Actor::BOOL_FLAGS::kEssential);
                actor->AllowPCDialogue(true);
            }
            const uint32_t spawnedFid = ref->GetFormID();
            {
                std::lock_guard<std::mutex> lock(g_branchingMutex);
                g_branchingByFormId[spawnedFid] = state;
                g_branchingByName[state.npcName] = state;
            }
            std::ostringstream fidHex;
            fidHex << "0x" << std::uppercase << std::hex << std::setw(8) << std::setfill('0') << spawnedFid;
            WriteExecLog("SpawnBranchingNpc spawned " + state.npcName + " (" + fidHex.str() + ") out-of-sight @" +
                         std::to_string(static_cast<int>(distMeters)) + "m with " + std::to_string(state.nodes.size()) + " nodes");
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_branching_npc", true, "Spawned branching-dialogue NPC out of sight",
                "{\"form_id\":\"" + fidHex.str() + "\",\"tree_id\":\"" + EscapeJsonVal(state.treeId) + "\"}");
        } else {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_branching_npc", false, "CreateReferenceAtLocation failed", "{}");
        }
    });
}

bool GameCommandExecutor::HandleActorActivatedForBranchingDialogue(uint32_t targetFormId, const std::string& targetName) {
    BranchingNpcState matched;
    bool found = false;
    {
        std::lock_guard<std::mutex> lock(g_branchingMutex);
        auto it = g_branchingByFormId.find(targetFormId);
        if (it != g_branchingByFormId.end()) {
            matched = it->second;
            found = true;
        } else if (!targetName.empty()) {
            auto it2 = g_branchingByName.find(targetName);
            if (it2 != g_branchingByName.end()) {
                matched = it2->second;
                g_branchingByFormId[targetFormId] = matched;
                found = true;
            }
        }
    }
    if (!found) return false;
    ShowBranchingNodeDialog(targetFormId, matched, matched.rootNodeId);
    return true;
}

// ---------------------------------------------------------------------------
// M29-2 (journal#540): Optional Morrowind/Fallout-Style Universal NPC Mortality
// ---------------------------------------------------------------------------
namespace {
    struct SavedMortalityFlags {
        bool actorEssential = false;
        bool baseEssential = false;
        bool baseProtected = false;
    };

    std::atomic<bool> g_universalMortalityEnabled{ false };
    std::mutex g_mortalityMutex;
    std::unordered_map<uint32_t, SavedMortalityFlags> g_savedMortalityFlags;

    int SweepLoadedActorsMortality(bool enableMortality) {
        auto* procLists = RE::ProcessLists::GetSingleton();
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!procLists) return 0;

        int affected = 0;
        std::lock_guard<std::mutex> lock(g_mortalityMutex);
        for (const auto& handle : procLists->highActorHandles) {
            auto actorPtr = handle.get();
            auto* actor = actorPtr.get();
            if (!actor || actor == player || actor->IsPlayerRef()) continue;
            const uint32_t fid = actor->GetFormID();
            auto* base = actor->GetActorBase();

            if (enableMortality) {
                const bool actorEss = actor->GetActorRuntimeData().boolFlags.all(RE::Actor::BOOL_FLAGS::kEssential);
                const bool baseEss = base && base->actorData.actorBaseFlags.all(RE::ACTOR_BASE_DATA::Flag::kEssential);
                const bool baseProt = base && base->actorData.actorBaseFlags.all(RE::ACTOR_BASE_DATA::Flag::kProtected);
                if (actorEss || baseEss || baseProt) {
                    if (!g_savedMortalityFlags.count(fid)) {
                        g_savedMortalityFlags[fid] = SavedMortalityFlags{ actorEss, baseEss, baseProt };
                    }
                    actor->GetActorRuntimeData().boolFlags.reset(RE::Actor::BOOL_FLAGS::kEssential);
                    if (base) {
                        base->actorData.actorBaseFlags.reset(
                            RE::ACTOR_BASE_DATA::Flag::kEssential,
                            RE::ACTOR_BASE_DATA::Flag::kProtected);
                    }
                    ++affected;
                }
            } else {
                auto it = g_savedMortalityFlags.find(fid);
                if (it != g_savedMortalityFlags.end()) {
                    if (it->second.actorEssential) {
                        actor->GetActorRuntimeData().boolFlags.set(RE::Actor::BOOL_FLAGS::kEssential);
                    }
                    if (base) {
                        if (it->second.baseEssential) {
                            base->actorData.actorBaseFlags.set(RE::ACTOR_BASE_DATA::Flag::kEssential);
                        }
                        if (it->second.baseProtected) {
                            base->actorData.actorBaseFlags.set(RE::ACTOR_BASE_DATA::Flag::kProtected);
                        }
                    }
                    ++affected;
                }
            }
        }
        if (!enableMortality) {
            g_savedMortalityFlags.clear();
        }
        return affected;
    }
}

void GameCommandExecutor::ApplyUniversalMortalityIfEnabled() {
    if (!g_universalMortalityEnabled.load(std::memory_order_relaxed)) {
        return;
    }
    SweepLoadedActorsMortality(true);
}

void GameCommandExecutor::ExecuteSetUniversalMortality(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    bool enabled = ExtractJsonBool(json, "enabled", false);
    g_universalMortalityEnabled.store(enabled, std::memory_order_relaxed);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "set_universal_mortality", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }
    taskIfc->AddTask([reqId, enabled]() {
        const int affected = SweepLoadedActorsMortality(enabled);
        WriteExecLog(std::string("SetUniversalMortality enabled=") + (enabled ? "true" : "false") +
                     " affected_npcs=" + std::to_string(affected));
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "set_universal_mortality",
            true,
            enabled ? "Universal NPC mortality enabled" : "Universal NPC mortality disabled (essential flags restored)",
            "{\"enabled\":" + std::string(enabled ? "true" : "false") +
                ",\"affected_npcs\":" + std::to_string(affected) + "}");
    });
}

void GameCommandExecutor::ExecuteWorldAction(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcIdStr = ExtractJsonString(json, "npc_id");
    std::string toolName = ExtractJsonString(json, "tool_name");
    std::string reason = ExtractJsonString(json, "reason");
    int amount = static_cast<int>(ExtractJsonNumber(json, "amount", 60.0));
    bool violent = ExtractJsonBool(json, "violent", false);

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        return;
    }

    taskIfc->AddTask([reqId, npcIdStr, toolName, reason, amount, violent]() {
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) return;

        RE::Actor* actor = nullptr;
        RE::FormID npcFid = ParseHexFormId(npcIdStr);
        if (npcFid != 0) {
            actor = RE::TESForm::LookupByID<RE::Actor>(npcFid);
        }

        if (toolName == "report_crime") {
            const int clamped = std::clamp(amount, 20, 1000);
            RE::TESFaction* crimeFaction = actor ? actor->GetCrimeFaction() : nullptr;
            if (!crimeFaction) {
                // Resolve current Hold Crime Faction from worldspace/cell name (default Whiterun 0x000267EA)
                RE::FormID holdFactionId = 0x000267EA;
                std::string wsName;
                if (auto* ws = player->GetWorldspace(); ws && ws->GetFormEditorID()) {
                    wsName = ws->GetFormEditorID();
                } else if (auto* cell = player->GetParentCell(); cell && cell->GetFormEditorID()) {
                    wsName = cell->GetFormEditorID();
                }
                std::string low = wsName;
                std::transform(low.begin(), low.end(), low.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
                if (low.find("windhelm") != std::string::npos || low.find("eastmarch") != std::string::npos) holdFactionId = 0x000267E3;
                else if (low.find("solitude") != std::string::npos || low.find("haafingar") != std::string::npos) holdFactionId = 0x00029DB0;
                else if (low.find("riften") != std::string::npos || low.find("rift") != std::string::npos) holdFactionId = 0x000267EB;
                else if (low.find("markarth") != std::string::npos || low.find("reach") != std::string::npos) holdFactionId = 0x0002816C;
                else if (low.find("falkreath") != std::string::npos) holdFactionId = 0x00028170;
                else if (low.find("morthal") != std::string::npos || low.find("hjaalmarch") != std::string::npos) holdFactionId = 0x0002816D;
                else if (low.find("dawnstar") != std::string::npos || low.find("pale") != std::string::npos) holdFactionId = 0x0002816E;
                else if (low.find("winterhold") != std::string::npos) holdFactionId = 0x0002816F;
                crimeFaction = RE::TESForm::LookupByID<RE::TESFaction>(holdFactionId);
            }
            if (crimeFaction) {
                crimeFaction->ModCrimeGold(clamped, violent);
                const int totalBounty = crimeFaction->GetCrimeGold();
                std::string hud = "[РОЗЫСК +" + std::to_string(clamped) + " септимов]";
                if (!reason.empty()) hud += " " + reason;
                RE::SendHUDMessage::ShowHUDMessage(hud.c_str());

                // Fixes journal#729: Alert nearby living Hold Guards in the same cell / within ~65m
                // so they immediately rush to the player's location (e.g. into Dragonsreach) instead
                // of standing idle in adjacent rooms while bounty accumulates!
                int alertedGuards = 0;
                if (auto* procLists = RE::ProcessLists::GetSingleton()) {
                    const auto playerPos = player->GetPosition();
                    auto* playerCell = player->GetParentCell();
                    for (const auto& handle : procLists->highActorHandles) {
                        auto guardPtr = handle.get();
                        auto* guard = guardPtr.get();
                        if (!guard || guard == player || guard->IsDead() || guard->IsDisabled()) continue;
                        if (playerCell && guard->GetParentCell() != playerCell) continue;
                        const bool sameFaction = (guard->GetCrimeFaction() == crimeFaction) || guard->IsInFaction(crimeFaction);
                        std::string gName = (guard->GetName() && guard->GetName()[0] != '\0') ? std::string(guard->GetName()) : std::string();
                        std::string gLow = gName;
                        std::transform(gLow.begin(), gLow.end(), gLow.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
                        const bool looksLikeGuard = (gLow.find("guard") != std::string::npos || gLow.find("страж") != std::string::npos);
                        if (!sameFaction && !looksLikeGuard) continue;
                        const float dist = guard->GetPosition().GetDistance(playerPos);
                        if (dist > 4550.0f) continue; // ~65m
                        if (violent || clamped >= 250 || totalBounty >= 500) {
                            guard->StartCombat(player);
                        } else {
                            guard->EvaluatePackage(false, false);
                            guard->StartCombat(player);
                        }
                        alertedGuards++;
                        if (alertedGuards >= 4) break;
                    }
                }
                WriteExecLog("ExecuteWorldAction: report_crime ModCrimeGold(" + std::to_string(clamped) +
                             ", violent=" + (violent ? "true" : "false") + ", total=" + std::to_string(totalBounty) +
                             ", alerted_guards=" + std::to_string(alertedGuards) + ") reason=" + reason);
            }
            return;
        }

        if (toolName == "attack_target") {
            if (actor && !actor->IsDead() && actor != player) {
                // If this actor is a Hold Guard with 0 crime gold, add a violent disturbance bounty
                // so Skyrim's guard AI does not immediately cancel combat on the next tick.
                if (auto* cf = actor->GetCrimeFaction(); cf && cf->GetCrimeGold() == 0) {
                    cf->ModCrimeGold(60, true);
                }
                actor->StartCombat(player);
                std::string npcName = (actor->GetName() && actor->GetName()[0] != '\0')
                    ? std::string(actor->GetName())
                    : npcIdStr;
                std::string hud = "[ВРАЖДА] " + npcName + " бросается в бой!";
                RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
                WriteExecLog("ExecuteWorldAction: attack_target StartCombat(player) by " + npcName);
            }
            return;
        }
    });
}

namespace {
    std::vector<uint8_t> DecodeBase64Pcm(const std::string& b64) {
        static const int8_t kTable[256] = {
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,62,-1,-1,-1,63,
            52,53,54,55,56,57,58,59,60,61,-1,-1,-1,-1,-1,-1,
            -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9,10,11,12,13,14,
            15,16,17,18,19,20,21,22,23,24,25,-1,-1,-1,-1,-1,
            -1,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,
            41,42,43,44,45,46,47,48,49,50,51,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,
            -1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1,-1
        };
        std::vector<uint8_t> out;
        out.reserve((b64.size() * 3) / 4);
        int val = 0, valb = -8;
        for (unsigned char c : b64) {
            if (c == '=') break;
            int8_t d = kTable[c];
            if (d == -1) continue;
            val = (val << 6) + d;
            valb += 6;
            if (valb >= 0) {
                out.push_back(static_cast<uint8_t>((val >> valb) & 0xFF));
                valb -= 8;
            }
        }
        return out;
    }
}

void GameCommandExecutor::ExecuteNpcAudioStreamStart(const std::string& json) {
    std::string streamId = ExtractJsonString(json, "stream_id");
    std::string npcIdStr = ExtractJsonString(json, "npc_id");
    uint32_t sampleRate = static_cast<uint32_t>(ExtractJsonNumber(json, "sample_rate", 24000.0));
    bool priority = ExtractJsonBool(json, "priority", true);
    RE::FormID fid = ParseHexFormId(npcIdStr);

    if (auto* taskIfc = SKSE::GetTaskInterface()) {
        taskIfc->AddTask([streamId, fid, sampleRate, priority]() {
            SpatialAudioPlayer::GetSingleton()->BeginStream(streamId, fid, sampleRate, true, priority);
        });
    } else {
        SpatialAudioPlayer::GetSingleton()->BeginStream(streamId, fid, sampleRate, true, priority);
    }
}

void GameCommandExecutor::ExecuteNpcAudioStreamChunk(const std::string& json) {
    std::string streamId = ExtractJsonString(json, "stream_id");
    std::string pcmB64 = ExtractJsonString(json, "pcm_b64");
    if (streamId.empty() || pcmB64.empty()) return;
    auto pcm = DecodeBase64Pcm(pcmB64);
    if (!pcm.empty()) {
        SpatialAudioPlayer::GetSingleton()->PushStreamChunk(streamId, std::move(pcm));
    }
}

void GameCommandExecutor::ExecuteNpcAudioStreamEnd(const std::string& json) {
    std::string streamId = ExtractJsonString(json, "stream_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string transcript = ExtractJsonString(json, "transcript");
    SpatialAudioPlayer::GetSingleton()->EndStream(streamId, transcript);
    if (!transcript.empty()) {
        WriteExecLog("NpcAudioStreamEnd ok: " + npcName + ": " + transcript);
    }
}

void GameCommandExecutor::ExecuteSetNpcAiLease(const std::string& json) {
    const std::string actorIdStr = ExtractJsonString(json, "actor_id");
    const bool active = ExtractJsonBool(json, "active", true);
    const uint32_t ttlSeconds = static_cast<uint32_t>(ExtractJsonNumber(json, "ttl_seconds", 90.0));
    const std::string reason = ExtractJsonString(json, "reason");

    if (auto* taskIfc = SKSE::GetTaskInterface()) {
        taskIfc->AddTask([actorIdStr, active, ttlSeconds, reason]() {
            RE::Actor* actor = ResolveActorStrict(actorIdStr);
            if (!actor) {
                RE::FormID rawFid = ParseHexFormId(actorIdStr);
                if (rawFid != 0) {
                    if (active) {
                        VanillaAiInterceptor::GetSingleton()->AcquireLease(rawFid, ttlSeconds, reason.empty() ? "action_graph" : reason);
                    } else {
                        VanillaAiInterceptor::GetSingleton()->ReleaseLease(rawFid, true);
                    }
                }
                return;
            }
            const RE::FormID fid = actor->GetFormID();
            if (active) {
                VanillaAiInterceptor::GetSingleton()->AcquireLease(fid, ttlSeconds, reason.empty() ? "action_graph" : reason);
            } else {
                VanillaAiInterceptor::GetSingleton()->ReleaseLease(fid, true);
            }
        });
    }
}

void GameCommandExecutor::ExecuteWatchActors(const std::string& json) {
    const std::string planId = ExtractJsonString(json, "plan_id");
    const std::string phase = ExtractJsonString(json, "phase");
    const std::string primaryIdStr = ExtractJsonString(json, "primary_actor_id");
    const std::string targetIdStr = ExtractJsonString(json, "target_actor_id");
    const std::string nextIdStr = ExtractJsonString(json, "next_actor_id");
    const bool resetToIdle = (json.find("\"reset_to_idle\":true") != std::string::npos)
        || (json.find("\"reset_to_idle\": true") != std::string::npos);

    if (auto* taskIfc = SKSE::GetTaskInterface()) {
        taskIfc->AddTask([planId, phase, primaryIdStr, targetIdStr, nextIdStr, resetToIdle]() {
            auto resolveFid = [](const std::string& idStr) -> RE::FormID {
                if (idStr.empty() || idStr == "player") return 0;
                if (RE::Actor* a = ResolveActorStrict(idStr)) {
                    return a->GetFormID();
                }
                return ParseHexFormId(idStr);
            };
            const RE::FormID primaryFid = resolveFid(primaryIdStr);
            const RE::FormID targetFid = resolveFid(targetIdStr);
            const RE::FormID nextFid = resolveFid(nextIdStr);
            NpcWatchManager::GetSingleton()->UpdateWatch(planId, phase, primaryFid, targetFid, nextFid, resetToIdle);
        });
    }
}

void GameCommandExecutor::ExecuteDirectorCam(const std::string& json) {
    const std::string reqId = ExtractJsonString(json, "request_id");
    const std::string action = ExtractJsonString(json, "action");
    const float x = static_cast<float>(ExtractJsonNumber(json, "x", 0.0));
    const float y = static_cast<float>(ExtractJsonNumber(json, "y", 0.0));
    const float z = static_cast<float>(ExtractJsonNumber(json, "z", 0.0));
    const float pitch = static_cast<float>(ExtractJsonNumber(json, "pitch", 0.0));
    const float yaw = static_cast<float>(ExtractJsonNumber(json, "yaw", 0.0));

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "director_cam", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, action, x, y, z, pitch, yaw]() {
        auto* cam = RE::PlayerCamera::GetSingleton();
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!cam || !player) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "director_cam", false, "PlayerCamera or PlayerCharacter unavailable", "{}");
            return;
        }

        if (action == "get_pose") {
            const bool isFree = cam->IsInFreeCameraMode();
            RE::NiPoint3 pos = RE::PlayerCamera::GetActiveCameraPosition();
            float outYaw = player->GetAngleZ();
            float outPitch = player->GetAngleX();
            float freeRotX = 0.0f;
            float freeRotY = 0.0f;
            if (isFree && cam->currentState) {
                auto* fcs = static_cast<RE::FreeCameraState*>(cam->currentState.get());
                pos = fcs->translation;
                // Verified live on SkyrimSE 1.7.104.0: FreeCameraState::rotation.x is PITCH, .y is YAW!
                freeRotX = fcs->rotation.x;
                freeRotY = fcs->rotation.y;
                outPitch = freeRotX;
                outYaw = freeRotY;
            }
            const auto* cell = player->GetParentCell();
            const std::string cellId = cell ? WitnessResolver::FormatFormId(cell->GetFormID()) : "";
            const std::string cellName = (cell && cell->GetName() && cell->GetName()[0] != '\0')
                ? std::string(cell->GetName())
                : cellId;
            std::ostringstream data;
            data << std::fixed << std::setprecision(4)
                 << "{\"x\":" << pos.x
                 << ",\"y\":" << pos.y
                 << ",\"z\":" << pos.z
                 << ",\"yaw\":" << outYaw
                 << ",\"pitch\":" << outPitch
                 << ",\"free_rot_x\":" << freeRotX
                 << ",\"free_rot_y\":" << freeRotY
                 << ",\"is_free_cam\":" << (isFree ? "true" : "false")
                 << ",\"cell_id\":\"" << EscapeJsonVal(cellId) << "\""
                 << ",\"cell_name\":\"" << EscapeJsonVal(cellName) << "\"}";
            WriteExecLog("DirectorCam get_pose: " + data.str());
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "director_cam", true, "Captured camera pose", data.str());
            return;
        }

        if (action == "set_pose") {
            // NEVER call cam->ToggleFreeCameraMode(false) programmatically from SKSE::TaskInterface:
            // verified via live A/B test on SkyrimSE 1.7.104.0 (v3-v8) that programmatic ToggleFreeCameraMode
            // causes a silent CTD, whereas mutating FreeCameraState when already in FreeCamera (console `tfc`) is safe.
            if (cam->IsInFreeCameraMode() && cam->currentState) {
                auto* fcs = static_cast<RE::FreeCameraState*>(cam->currentState.get());
                fcs->translation = RE::NiPoint3{ x, y, z };
                // Verified live on SkyrimSE 1.7.104.0: FreeCameraState::rotation.x is PITCH, .y is YAW!
                fcs->rotation.x = pitch;
                fcs->rotation.y = yaw;
                std::ostringstream data;
                data << std::fixed << std::setprecision(4)
                     << "{\"x\":" << x << ",\"y\":" << y << ",\"z\":" << z
                     << ",\"yaw\":" << yaw << ",\"pitch\":" << pitch << ",\"is_free_cam\":true}";
                WriteExecLog("DirectorCam set_pose: " + data.str());
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "director_cam", true, "Positioned FreeCamera", data.str());
            } else {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "director_cam", false, "FreeCameraMode not active (enable via console 'tfc' first)", "{}");
            }
            return;
        }

        if (action == "reset") {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "director_cam", true, "DirectorCam reset requires console 'tfc' toggle", "{\"is_free_cam\":" + std::string(cam->IsInFreeCameraMode() ? "true" : "false") + "}");
            return;
        }

        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "director_cam", false, "Unknown director_cam action: " + action, "{}");
    });
}
