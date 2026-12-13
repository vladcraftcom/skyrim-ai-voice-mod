#include "GameCommandExecutor.h"
#include "SidecarClient.h"
#include "WitnessResolver.h"
#include "RE/Skyrim.h"
#include "RE/B/BGSSaveLoadManager.h"
#include "RE/F/FunctionArguments.h"
#include "RE/I/IMessageBoxCallback.h"
#include "RE/M/MessageBoxData.h"
#include "RE/M/MessageBoxMenu.h"
#include "RE/S/SendHUDMessage.h"
#include "RE/T/TESDataHandler.h"
#include "RE/T/TESObjectBOOK.h"
#include "RE/T/TESQuest.h"
#include "RE/U/UIMessageDataFactory.h"
#include "RE/V/VirtualMachine.h"
#include "SKSE/API.h"
#include <cmath>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <sstream>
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
        RE::FormID baseId = ParseHexFormId(baseFormHex);
        auto* baseObj = baseId ? RE::TESForm::LookupByID<RE::TESBoundObject>(baseId) : nullptr;
        if (!baseObj) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "Base form not found: " + baseFormHex, "{}");
            return;
        }
        auto* anchor = ResolveActorByIdOrPlayer(nearActorId);
        auto* dataHandler = RE::TESDataHandler::GetSingleton();
        if (!anchor || !dataHandler) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_actor", false, "Anchor actor or TESDataHandler unavailable", "{}");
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
    std::string reqId = ExtractJsonString(json, "request_id");
    std::string title = ExtractJsonString(json, "title");
    std::string sender = ExtractJsonString(json, "sender");
    std::string body = ExtractJsonString(json, "body");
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

        // Pick a real vanilla note TESObjectBOOK (non-skill-book) to carry our custom title.
        RE::TESObjectBOOK* noteForm = nullptr;
        for (auto* book : dataHandler->GetFormArray<RE::TESObjectBOOK>()) {
            if (book && !book->TeachesSkill() && !book->TeachesSpell() && book->GetName() && book->GetName()[0] != '\0') {
                std::string bname = book->GetName();
                if (bname.find("Note") != std::string::npos || bname.find("Letter") != std::string::npos) {
                    noteForm = book;
                    break;
                }
            }
        }
        if (!noteForm) {
            auto& books = dataHandler->GetFormArray<RE::TESObjectBOOK>();
            if (!books.empty()) noteForm = books.front();
        }

        if (!noteForm) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "spawn_courier_note", false, "No TESObjectBOOK note template found", "{}");
            return;
        }

        noteForm->SetFullName(title.c_str());

        bool vmDispatched = false;
        if (courierQuest) {
            if (auto* vm = RE::BSScript::Internal::VirtualMachine::GetSingleton()) {
                if (auto* policy = vm->GetObjectHandlePolicy()) {
                    RE::VMHandle handle = policy->GetHandleForObject(
                        static_cast<RE::VMTypeID>(RE::TESQuest::FORMTYPE), courierQuest);
                    if (handle != policy->EmptyHandle()) {
                        RE::TESForm* argForm = noteForm;
                        auto* args = RE::MakeFunctionArguments(std::move(argForm));
                        RE::BSTSmartPointer<RE::BSScript::IStackCallbackFunctor> cb;
                        vmDispatched = vm->DispatchMethodCall(
                            handle,
                            RE::BSFixedString("WICourierScript"),
                            RE::BSFixedString("AddItemToContainer"),
                            args,
                            cb
                        );
                    }
                }
            }
            if (!courierQuest->IsRunning()) {
                courierQuest->Start();
            }
        }

        // Also ensure note is in WICourierContainer if VM dispatch didn't bind.
        if (!vmDispatched && courierContainer) {
            courierContainer->AddObjectToContainer(noteForm, nullptr, 1, nullptr);
        }

        std::string courierHex;
        if (courierActor) {
            courierActor->Enable(false);
            courierActor->MoveTo(player);
            courierActor->MoveToNearestNavmesh();
            courierActor->EvaluatePackage(true, false);
            courierHex = WitnessResolver::FormatFormId(courierActor->GetFormID());
        }

        std::string hudMsg = "Courier approaching with: " + title;
        RE::SendHUDMessage::ShowHUDMessage(hudMsg.c_str());

        std::ostringstream data;
        data << "{\"courier_id\":\"" << courierHex << "\","
             << "\"note_form_id\":\"" << WitnessResolver::FormatFormId(noteForm->GetFormID()) << "\","
             << "\"quest_found\":" << (courierQuest ? "true" : "false") << ","
             << "\"quest_running\":" << (courierQuest && courierQuest->IsRunning() ? "true" : "false") << ","
             << "\"container_found\":" << (courierContainer ? "true" : "false") << ","
             << "\"vm_dispatched\":" << (vmDispatched ? "true" : "false") << "}";

        WriteExecLog("SpawnCourierNote ok: courier=" + courierHex + " vm=" + (vmDispatched ? "true" : "false") + " title=" + title);
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId,
            "spawn_courier_note",
            true,
            "Dispatched WICourier (" + courierHex + ") with note '" + title + "'",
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
        explicit AiCostMenuCallback(std::vector<std::string> models)
            : models_(std::move(models)) {}

        void operator()(std::uint8_t a_button) override {
            if (a_button < models_.size()) {
                const auto& chosen = models_[a_button];
                WriteExecLog("AiCostMenu: player selected model " + chosen);
                SidecarClient::GetSingleton()->SendSetLlmModel(chosen);
                std::string hud = "Skyrim AI: Switching model to " + chosen;
                RE::SendHUDMessage::ShowHUDMessage(hud.c_str());
            } else {
                WriteExecLog("AiCostMenu: closed without model change");
            }
        }

    private:
        std::vector<std::string> models_;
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

    auto* taskIfc = SKSE::GetTaskInterface();
    if (!taskIfc) {
        SidecarClient::GetSingleton()->SendCommandAck(
            reqId, "show_ai_cost_menu", false, "SKSE TaskInterface unavailable", "{}");
        return;
    }

    taskIfc->AddTask([reqId, activeModel, promptTokens, completionTokens, totalTokens, estimatedUsd, callsCount]() {
        auto* msgData = RE::UIMessageDataFactory::Create<RE::MessageBoxData>();
        if (!msgData) {
            SidecarClient::GetSingleton()->SendCommandAck(
                reqId, "show_ai_cost_menu", false, "UIMessageDataFactory::Create<MessageBoxData> returned null", "{}");
            return;
        }

        std::ostringstream body;
        body << "Skyrim AI Cost Control & Model Selector\n"
             << "Active Model: " << activeModel << "\n"
             << "Calls: " << callsCount
             << " | Tokens: " << totalTokens
             << " (in " << promptTokens << " / out " << completionTokens << ")\n"
             << "Estimated Session Cost: $" << std::fixed << std::setprecision(4) << estimatedUsd << " USD\n\n"
             << "Select an OpenAI model to switch live:";

        std::vector<std::string> selectable = { "gpt-4o-mini", "gpt-4.1-mini", "gpt-4o" };
        msgData->bodyText = body.str().c_str();
        for (const auto& m : selectable) {
            std::string btn = (m == activeModel) ? ("* " + m) : m;
            msgData->buttonText.push_back(RE::BSString(btn.c_str()));
        }
        msgData->buttonText.push_back(RE::BSString("Close"));
        msgData->cancelButtonIndex = static_cast<std::int8_t>(selectable.size());
        msgData->isCancellable = true;
        msgData->useHtml = false;
        msgData->verticalButtons = true;
        msgData->callback = RE::make_smart<AiCostMenuCallback>(selectable);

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
