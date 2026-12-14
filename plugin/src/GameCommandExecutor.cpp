#include "GameCommandExecutor.h"
#include "SidecarClient.h"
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
        RE::FormID fid = ParseHexFormId(hex);
        if (fid != 0) {
            if (auto* npc = RE::TESForm::LookupByID<RE::TESNPC>(fid)) {
                return npc;
            }
        }
        std::string lowerHint = labelHint;
        std::transform(lowerHint.begin(), lowerHint.end(), lowerHint.begin(), ::tolower);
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

        RE::TESNPC* banditFallback = nullptr;
        for (auto* npc : dataHandler->GetFormArray<RE::TESNPC>()) {
            if (!npc || !npc->GetName() || npc->GetName()[0] == '\0') continue;
            std::string n = npc->GetName();
            std::transform(n.begin(), n.end(), n.begin(), ::tolower);
            if (!keyword.empty() && n.find(keyword) != std::string::npos) {
                return npc;
            }
            if (!banditFallback && n.find("bandit") != std::string::npos) {
                banditFallback = npc;
            }
        }
        return banditFallback;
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
        try {
            return static_cast<RE::FormID>(std::stoul(hexStr, nullptr, 16));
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
}

GameCommandExecutor* GameCommandExecutor::GetSingleton() {
    static GameCommandExecutor instance;
    return &instance;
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
    if (json.find("\"type\":\"teleport_to_location\"") != std::string::npos) {
        ExecuteTeleportToLocation(json);
        return true;
    }
    if (json.find("\"type\":\"move_npc_to_player\"") != std::string::npos) {
        ExecuteMoveNpcToPlayer(json);
        return true;
    }
    if (json.find("\"type\":\"set_god_mode\"") != std::string::npos) {
        ExecuteSetGodMode(json);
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
                if (!customName.empty()) {
                    ref->SetDisplayName(RE::BSFixedString(customName.c_str()), true);
                }
                if (hostile && player) {
                    if (auto* spawnedActor = ref->As<RE::Actor>()) {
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

        // Pick a real vanilla parchment note/letter TESObjectBOOK (non-skill, non-spell, with a
        // valid 3D inventoryModel) and clone it via CreateDuplicateForm so each courier letter has
        // a unique FormID, title, and body text while keeping its valid 3D model intact.
        RE::TESObjectBOOK* baseNote = nullptr;
        for (auto* book : dataHandler->GetFormArray<RE::TESObjectBOOK>()) {
            if (book && book->inventoryModel && !book->TeachesSkill() && !book->TeachesSpell() &&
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
                if (book && book->inventoryModel && !book->TeachesSkill() && !book->TeachesSpell()) {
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

        const bool isCyrillic =
            containsCyrillic(title) || containsCyrillic(resolvedBody) || containsCyrillic(sender);
        std::string fullLetter = title;
        if (!sender.empty()) {
            fullLetter += (isCyrillic ? "\nОт: " : "\nFrom: ") + sender;
        }
        if (!resolvedBody.empty()) {
            fullLetter += "\n\n" + resolvedBody;
        }
        // Skyrim BookMenu single-sheet note UV mapping stretches Scaleform height by ~1.14x
        // relative to width (128x128 rendered as 258x294px, w/h=0.878). Keep width/height ~= 1.14
        // so the crimson wax seal always renders 1:1 round, ~2x larger for prominent visual
        // presence while staying cleanly on Page 1.
        const size_t charCount = utf8CharCount(title) + utf8CharCount(sender) + utf8CharCount(resolvedBody);
        int sealW = 228;
        int sealH = 200;
        if (charCount > 180) {
            sealW = 200;
            sealH = 176;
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
        struct CourierEvalPackageCallback : public RE::BSScript::IStackCallbackFunctor {
            void operator()(RE::BSScript::Variable) override {
                if (auto* t = SKSE::GetTaskInterface()) {
                    t->AddTask([]() {
                        if (auto* c = RE::TESForm::LookupByID<RE::Actor>(0x00039FB7)) {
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

        if (courierQuest) {
            // ALST id=2: LocationCenterMarker — bind to the authentic settlement marker when available.
            courierQuest->ForceRefIntoAlias(2, spawnMarker ? spawnMarker : static_cast<RE::TESObjectREFR*>(player));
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
                                    RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb(
                                        new CourierEvalPackageCallback());
                                    locationAliasForced = vm->DispatchMethodCall(
                                        locObj, "ForceLocationTo", args, cb);
                                }
                            }
                        }
                    }
                }
            }
        }

        std::string courierHex;
        std::string spawnStrategy = "none";
        if (courierActor) {
            const bool alreadyNearby =
                !courierActor->IsDisabled() &&
                courierActor->GetParentCell() == player->GetParentCell() &&
                courierActor->GetPosition().GetDistance(pPos) <= (45.0f * WitnessResolver::kUnitsPerMeter);

            courierActor->Enable(false);
            courierActor->EnableAI(true);
            courierActor->AllowPCDialogue(true);

            if (alreadyNearby) {
                spawnStrategy = "already_nearby";
            } else if (spawnMarker) {
                courierActor->MoveTo(spawnMarker);
                courierActor->MoveToNearestNavmesh();
                const auto cPos = courierActor->GetPosition();
                const float faceAngle = std::atan2(pPos.x - cPos.x, pPos.y - cPos.y);
                courierActor->data.angle.z = faceAngle;
                spawnStrategy = chosenMarkerStrategy;
            } else {
                // Unmarked wilderness fallback: spawn 60m outside the player's FOV on nearest navmesh.
                courierActor->MoveTo(player);
                const float behindAngle = player->GetAngleZ() + 3.14159265f;
                const float distUnits = 60.0f * WitnessResolver::kUnitsPerMeter;
                RE::NiPoint3 distantPos{
                    pPos.x + std::sin(behindAngle) * distUnits,
                    pPos.y + std::cos(behindAngle) * distUnits,
                    pPos.z + 10.0f
                };
                courierActor->SetPosition(distantPos, true);
                courierActor->MoveToNearestNavmesh();
                const auto cPos = courierActor->GetPosition();
                const float faceAngle = std::atan2(pPos.x - cPos.x, pPos.y - cPos.y);
                courierActor->data.angle.z = faceAngle;
                spawnStrategy = "wilderness_distant_navmesh";
            }
            courierActor->EvaluatePackage(true, true);
            courierHex = WitnessResolver::FormatFormId(courierActor->GetFormID());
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

        RE::Actor* npc = nullptr;
        RE::FormID npcFid = ParseHexFormId(npcId);
        if (npcFid != 0) {
            if (auto* f = RE::TESForm::LookupByID(npcFid)) {
                npc = f->As<RE::Actor>();
            }
        }
        std::string label = !npcName.empty() ? npcName : (npc && npc->GetName() ? npc->GetName() : npcId);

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

void GameCommandExecutor::ExecuteNpcSpeakAmbient(const std::string& json) {
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string npcId = ExtractJsonString(json, "npc_id");
    std::string npcName = ExtractJsonString(json, "npc_name");
    std::string text = ExtractJsonString(json, "text");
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

    taskIfc->AddTask([reqId, npcId, npcName, text]() {
        std::string line = npcName + " (mutters): " + text;
        RE::SendHUDMessage::ShowHUDMessage(line.c_str());
        WriteExecLog("NpcSpeakAmbient ok: " + line);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "npc_speak_ambient",
            true,
            line,
            "{\"npc_id\":\"" + EscapeJsonVal(npcId) + "\",\"npc_name\":\"" + EscapeJsonVal(npcName) + "\",\"spatial_3d\":true}"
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

    taskIfc->AddTask([reqId, itemId, baseFormHex, customName, loreDesc, targetActorId, nearActorId, temperMult]() {
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        auto* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESBoundObject>(baseId) : nullptr;
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_custom_item", false, "Base item form not found: " + baseFormHex, "{}");
            return;
        }

        // Resolve target actor (inventory mode) or anchor actor (world spawn mode).
        RE::Actor* target = nullptr;
        if (!targetActorId.empty()) {
            if (targetActorId == "player") {
                target = RE::PlayerCharacter::GetSingleton();
            } else {
                RE::FormID tfid = ParseHexFormId(targetActorId);
                if (tfid != 0) {
                    if (auto* f = RE::TESForm::LookupByID(tfid)) {
                        target = f->As<RE::Actor>();
                    }
                }
            }
        }

        // Instantiate a real in-world reference first so we can apply custom display name
        // (`SetDisplayName` -> `ExtraTextDisplayData`) and boosted temper (`ExtraHealth`),
        // then transfer into target actor's inventory if requested.
        auto* anchor = target ? target : ResolveActorByIdOrPlayer(nearActorId);
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!anchor || !dataHandler || !anchor->GetParentCell()) {
            // Fallback: add directly to target/player inventory without world ref if cell unavailable.
            auto* fallbackActor = target ? target : RE::PlayerCharacter::GetSingleton();
            if (!fallbackActor) {
                SidecarClient::GetSingleton()->SendCommandAck(
                    reqId, "spawn_custom_item", false, "No valid actor/cell for custom item spawn", "{}");
                return;
            }
            fallbackActor->AddObjectToContainer(baseObj, nullptr, 1, nullptr);
            RE::SendHUDMessage::ShowHUDMessage(("[LEGENDARY] " + customName).c_str());
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId,
                "spawn_custom_item",
                true,
                "Spawned custom item '" + customName + "' (fallback inventory)",
                "{\"mode\":\"inventory_fallback\",\"custom_name\":\"" + EscapeJsonVal(customName) + "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) + "\"}"
            );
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

        // Apply custom legendary display name (`ExtraTextDisplayData`) & boosted temper (`ExtraHealth`).
        ref->SetDisplayName(RE::BSFixedString(customName.c_str()), true);
        if (temperMult > 1.01f) {
            if (auto* extraHealth = RE::BSExtraData::Create<RE::ExtraHealth>()) {
                extraHealth->health = temperMult;
                ref->extraList.Add(extraHealth);
            }
        }

        std::string spawnedHex = WitnessResolver::FormatFormId(ref->GetFormID());
        std::string mode = "world";
        std::string targetHex = "world";
        if (target) {
            target->PickUpObject(ref, 1, false, true);
            mode = "inventory";
            targetHex = (target == RE::PlayerCharacter::GetSingleton())
                ? "player"
                : WitnessResolver::FormatFormId(target->GetFormID());
        }

        std::string hudMsg = "[LEGENDARY] " + customName + " (" + mode + ")";
        RE::SendHUDMessage::ShowHUDMessage(hudMsg.c_str());
        WriteExecLog("SpawnCustomItem ok: name='" + customName + "' base=" + baseFormHex +
            " temper=" + std::to_string(temperMult) + " mode=" + mode + " target=" + targetHex +
            " ref=" + spawnedHex);

        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_custom_item",
            true,
            "Spawned legendary item '" + customName + "' (" + mode + " @ " + targetHex + ")",
            "{\"mode\":\"" + mode + "\",\"target_actor_id\":\"" + targetHex +
            "\",\"form_id\":\"" + spawnedHex + "\",\"item_id\":\"" + EscapeJsonVal(itemId) +
            "\",\"base_form_id\":\"" + EscapeJsonVal(baseFormHex) +
            "\",\"custom_name\":\"" + EscapeJsonVal(customName) +
            "\",\"temper_health_mult\":" + std::to_string(temperMult) + "}"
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
