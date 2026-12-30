#include "SidecarClient.h"
#include "VanillaAiInterceptor.h"
#include "GameCommandExecutor.h"
#include "RE/Skyrim.h"
#include "RE/S/SendHUDMessage.h"
#include "SKSE/SKSE.h"

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <winhttp.h>
#pragma comment(lib, "winhttp.lib")

#include <chrono>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <sstream>
#include <vector>

namespace {
    void WriteSidecarLog(const std::string& message) {
        try {
            const char* userProfile = std::getenv("USERPROFILE");
            if (!userProfile) return;
            auto path = std::filesystem::path(userProfile);
            path /= "Documents";
            path /= "My Games";
            path /= "Skyrim Special Edition";
            path /= "SKSE";
            std::filesystem::create_directories(path);
            path /= "SkyrimAIVoiceMod_debug.txt";

            std::ofstream file(path, std::ios::app);
            if (file.is_open()) {
                file << "[SidecarClient] " << message << std::endl;
            }
        } catch (...) {
        }
    }

    void PostToMainThreadConsoleAndHud(const std::string& consoleMsg, const std::string& hudMsg) {
        if (auto* tasks = SKSE::GetTaskInterface()) {
            tasks->AddTask([consoleMsg, hudMsg]() {
                if (!consoleMsg.empty()) {
                    if (auto* console = RE::ConsoleLog::GetSingleton()) {
                        console->Print(consoleMsg.c_str());
                    }
                }
                if (!hudMsg.empty()) {
                    RE::SendHUDMessage::ShowHUDMessage(hudMsg.c_str());
                }
            });
        }
    }
}

SidecarClient* SidecarClient::GetSingleton() {
    static SidecarClient instance;
    return &instance;
}

void SidecarClient::Start(const std::wstring& host, uint16_t port, const std::wstring& path) {
    if (running_.exchange(true)) {
        return;
    }
    host_ = host;
    port_ = port;
    path_ = path;
    worker_ = std::thread(&SidecarClient::WorkerLoop, this);
    WriteSidecarLog("Worker thread started (target ws://127.0.0.1:" + std::to_string(port_) + "/ws/game)");
}

void SidecarClient::Stop() {
    if (!running_.exchange(false)) {
        return;
    }
    queueCv_.notify_all();
    if (worker_.joinable()) {
        worker_.join();
    }
}

std::string SidecarClient::EscapeJson(const std::string& input) {
    std::ostringstream oss;
    for (unsigned char c : input) {
        switch (c) {
            case '"': oss << "\\\""; break;
            case '\\': oss << "\\\\"; break;
            case '\b': oss << "\\b"; break;
            case '\f': oss << "\\f"; break;
            case '\n': oss << "\\n"; break;
            case '\r': oss << "\\r"; break;
            case '\t': oss << "\\t"; break;
            default:
                if (c < 0x20) {
                    oss << "\\u" << std::hex << std::setw(4) << std::setfill('0') << static_cast<int>(c);
                } else {
                    oss << static_cast<char>(c);
                }
        }
    }
    return oss.str();
}

std::string SidecarClient::FormatStringArrayJson(const std::vector<std::string>& items) {
    std::ostringstream oss;
    oss << "[";
    for (size_t i = 0; i < items.size(); ++i) {
        if (i > 0) oss << ",";
        oss << "\"" << EscapeJson(items[i]) << "\"";
    }
    oss << "]";
    return oss.str();
}

std::string SidecarClient::ExtractJsonStringField(const std::string& json, const std::string& field) {
    const std::string needle = "\"" + field + "\":\"";
    auto pos = json.find(needle);
    if (pos == std::string::npos) {
        return {};
    }
    pos += needle.size();
    std::string out;
    bool escaped = false;
    for (size_t i = pos; i < json.size(); ++i) {
        char c = json[i];
        if (escaped) {
            out.push_back(c);
            escaped = false;
        } else if (c == '\\') {
            escaped = true;
        } else if (c == '"') {
            break;
        } else {
            out.push_back(c);
        }
    }
    return out;
}

std::string SidecarClient::GenerateSimpleId() {
    static std::atomic<uint64_t> counter{ 1 };
    auto now = std::chrono::steady_clock::now().time_since_epoch().count();
    return "skse-" + std::to_string(now) + "-" + std::to_string(counter.fetch_add(1));
}

void SidecarClient::EnqueueJson(const std::string& json) {
    {
        std::lock_guard<std::mutex> lock(queueMutex_);
        if (sendQueue_.size() > 256) {
            sendQueue_.pop();
        }
        sendQueue_.push(json);
    }
    queueCv_.notify_one();
}

std::string SidecarClient::GetActiveCommitId() const {
    std::lock_guard<std::mutex> lock(commitMutex_);
    return activeCommitId_;
}

void SidecarClient::SetActiveCommitId(const std::string& commitId) {
    std::lock_guard<std::mutex> lock(commitMutex_);
    activeCommitId_ = commitId;
}

void SidecarClient::SendNewGame() {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"session_new_game\",\"payload\":{\"game_id\":\"skyrim\",\"world_pack\":\"skyrim\"}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendNpcActivated(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& nearbyNpcs) {
    std::vector<std::string> nearby = nearbyNpcs;
    if (nearby.empty()) nearby.push_back(npcId);
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"npc_activated\",\"payload\":{"
        << "\"npc_id\":\"" << EscapeJson(npcId) << "\","
        << "\"npc_name\":\"" << EscapeJson(npcName) << "\","
        << "\"scene\":{\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"weather\":null,\"game_time_hours\":" << gameTimeHours
        << ",\"player_activity\":null,\"npc_activity\":null,\"nearby_npcs\":" << FormatStringArrayJson(nearby) << ",\"nearby_items\":[]}}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendDialogueStarted(const std::string& npcId, const std::string& npcName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& nearbyNpcs) {
    std::vector<std::string> nearby = nearbyNpcs;
    if (nearby.empty()) nearby.push_back(npcId);
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"dialogue_started\",\"payload\":{"
        << "\"npc_id\":\"" << EscapeJson(npcId) << "\","
        << "\"npc_name\":\"" << EscapeJson(npcName) << "\","
        << "\"scene\":{\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"weather\":null,\"game_time_hours\":" << gameTimeHours
        << ",\"player_activity\":null,\"npc_activity\":null,\"nearby_npcs\":" << FormatStringArrayJson(nearby) << ",\"nearby_items\":[]}}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendDialogueEnded(const std::string& npcId, double gameTimeHours) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"dialogue_ended\",\"payload\":{"
        << "\"npc_id\":" << (npcId.empty() ? "null" : ("\"" + EscapeJson(npcId) + "\"")) << ","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendLocationEntered(const std::string& locationId, double gameTimeHours) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"location_entered\",\"payload\":{"
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendCombatHit(const std::string& attackerId, const std::string& targetId, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"combat_hit\",\"payload\":{"
        << "\"attacker_id\":\"" << EscapeJson(attackerId) << "\","
        << "\"target_id\":\"" << EscapeJson(targetId) << "\","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << ","
        << "\"witnesses\":" << FormatStringArrayJson(witnesses) << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendActorDeath(const std::string& killerId, const std::string& victimId, const std::string& victimName, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"actor_death\",\"payload\":{"
        << "\"killer_id\":\"" << EscapeJson(killerId) << "\","
        << "\"victim_id\":\"" << EscapeJson(victimId) << "\","
        << "\"victim_name\":\"" << EscapeJson(victimName) << "\","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << ","
        << "\"witnesses\":" << FormatStringArrayJson(witnesses) << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendPlayerDied(const std::string& killerId, const std::string& locationId, double gameTimeHours) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"player_died\",\"payload\":{"
        << "\"killer_id\":\"" << EscapeJson(killerId) << "\","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendPerceptionSnapshotJson(const std::string& locationId, bool isInterior, double gameTimeHours, const std::string& observationsJsonArray) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"perception_snapshot\",\"payload\":{"
        << "\"game_time_hours\":" << gameTimeHours << ","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"is_interior\":" << (isInterior ? "true" : "false") << ","
        << "\"observations\":" << observationsJsonArray << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendAuthoritySnapshotsJson(const std::string& snapshotsJsonArray) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"authority_snapshots_updated\",\"payload\":{"
        << "\"snapshots\":" << snapshotsJsonArray << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendUiMenuStateChanged(const std::string& menuName, bool isOpen) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"ui_menu_state_changed\",\"payload\":{"
        << "\"menu_name\":\"" << EscapeJson(menuName) << "\","
        << "\"is_open\":" << (isOpen ? "true" : "false") << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendCommandAck(const std::string& requestId, const std::string& command, bool success, const std::string& detail, const std::string& dataJson) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"command_ack\",\"payload\":{"
        << "\"request_id\":\"" << EscapeJson(requestId) << "\","
        << "\"command\":\"" << EscapeJson(command) << "\","
        << "\"success\":" << (success ? "true" : "false") << ","
        << "\"detail\":\"" << EscapeJson(detail) << "\","
        << "\"data\":" << (dataJson.empty() ? "{}" : dataJson) << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendWatchedActorCallback(
    const std::string& planId,
    const std::string& actorId,
    const std::string& eventKind,
    const std::string& detail,
    float distanceMeters,
    const std::string& dataJson,
    double gameTimeHours)
{
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"watched_actor_callback\",\"payload\":{"
        << "\"plan_id\":\"" << EscapeJson(planId) << "\","
        << "\"actor_id\":\"" << EscapeJson(actorId) << "\","
        << "\"event_kind\":\"" << EscapeJson(eventKind) << "\","
        << "\"detail\":\"" << EscapeJson(detail) << "\",";
    if (distanceMeters >= 0.0f) {
        oss << "\"distance_m\":" << distanceMeters << ",";
    }
    oss << "\"data\":" << (dataJson.empty() ? "{}" : dataJson) << ","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendPlayerConsentResult(const std::string& requestId, const std::string& npcId, bool accepted, const std::string& itemFormId, int amount) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"player_consent_result\",\"payload\":{"
        << "\"request_id\":\"" << EscapeJson(requestId) << "\","
        << "\"npc_id\":\"" << EscapeJson(npcId) << "\","
        << "\"accepted\":" << (accepted ? "true" : "false") << ","
        << "\"item_form_id\":\"" << EscapeJson(itemFormId) << "\","
        << "\"amount\":" << amount << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendSetLlmModel(const std::string& model) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"set_llm_model\",\"payload\":{"
        << "\"model\":\"" << EscapeJson(model) << "\"}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendBranchingChoiceSelected(
    const std::string& npcId,
    const std::string& treeId,
    const std::string& nodeId,
    const std::string& choiceId,
    const std::string& questHookId,
    double gameTimeHours
) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"branching_choice_selected\",\"payload\":{"
        << "\"npc_id\":\"" << EscapeJson(npcId) << "\","
        << "\"tree_id\":\"" << EscapeJson(treeId) << "\","
        << "\"node_id\":\"" << EscapeJson(nodeId) << "\","
        << "\"choice_id\":\"" << EscapeJson(choiceId) << "\",";
    if (!questHookId.empty()) {
        oss << "\"quest_hook_id\":\"" << EscapeJson(questHookId) << "\",";
    }
    oss << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendArtifactBoundTarget(
    const std::string& artifactId,
    const std::string& targetActorId,
    const std::string& targetActorName
) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"artifact_bound_target\",\"payload\":{"
        << "\"artifact_id\":\"" << EscapeJson(artifactId) << "\","
        << "\"target_actor_id\":\"" << EscapeJson(targetActorId) << "\","
        << "\"target_actor_name\":\"" << EscapeJson(targetActorName) << "\"}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendNpcInventoryUpdated(
    const std::string& npcId,
    const std::string& npcName,
    const std::vector<NpcInventoryItemPayload>& items
) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"npc_inventory_updated\",\"payload\":{"
        << "\"npc_id\":\"" << EscapeJson(npcId) << "\","
        << "\"npc_name\":\"" << EscapeJson(npcName) << "\","
        << "\"items\":[";
    for (size_t i = 0; i < items.size(); ++i) {
        if (i > 0) oss << ",";
        oss << "{\"form_id\":\"" << EscapeJson(items[i].formId) << "\","
            << "\"name\":\"" << EscapeJson(items[i].name) << "\","
            << "\"count\":" << items[i].count << "}";
    }
    oss << "]}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendPlayerJailEvent(
    const std::string& kind,
    const std::string& holdId,
    int bountyPaid,
    int daysJailed,
    double gameTimeHours,
    const std::vector<std::string>& witnesses
) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"player_jail_event\",\"payload\":{"
        << "\"kind\":\"" << EscapeJson(kind) << "\","
        << "\"hold_id\":\"" << EscapeJson(holdId) << "\","
        << "\"bounty_paid\":" << bountyPaid << ","
        << "\"days_jailed\":" << daysJailed << ","
        << "\"witnesses\":" << FormatStringArrayJson(witnesses) << ","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendRequestAiCostMenu() {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"request_ai_cost_menu\"}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendSetBanterInterval(uint64_t seconds) {
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"set_banter_interval\",\"payload\":{\"seconds\":" << seconds << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendCrimeDetected(const std::string& actorId, const std::string& crimeKind, const std::string& locationId, double gameTimeHours, const std::vector<std::string>& witnesses, float reputationDelta) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"crime_detected\",\"payload\":{"
        << "\"actor_id\":\"" << EscapeJson(actorId) << "\","
        << "\"crime_kind\":\"" << EscapeJson(crimeKind) << "\","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << ","
        << "\"witnesses\":" << FormatStringArrayJson(witnesses) << ","
        << "\"reputation_delta\":" << reputationDelta << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendQuestStageChanged(const std::string& questId, uint32_t stage, const std::string& locationId, double gameTimeHours, const std::string& summary, const std::vector<std::string>& witnesses, const std::string& questName, const std::string& questType, bool isCompleted) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"quest_stage_changed\",\"payload\":{"
        << "\"quest_id\":\"" << EscapeJson(questId) << "\","
        << "\"stage\":" << stage << ","
        << "\"location_id\":\"" << EscapeJson(locationId) << "\","
        << "\"game_time_hours\":" << gameTimeHours << ","
        << "\"summary\":\"" << EscapeJson(summary) << "\","
        << "\"witnesses\":" << FormatStringArrayJson(witnesses) << ","
        << "\"is_completed\":" << (isCompleted ? "true" : "false");
    if (!questName.empty()) {
        oss << ",\"quest_name\":\"" << EscapeJson(questName) << "\"";
    }
    if (!questType.empty()) {
        oss << ",\"quest_type\":\"" << EscapeJson(questType) << "\"";
    }
    oss << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendBookOpened(const std::string& formId, const std::string& title, bool isCustomCourierNote, double gameTimeHours) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"book_opened\",\"payload\":{"
        << "\"form_id\":\"" << EscapeJson(formId) << "\","
        << "\"title\":\"" << EscapeJson(title) << "\","
        << "\"is_custom_courier_note\":" << (isCustomCourierNote ? "true" : "false") << ","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendGameTimeAdvanced(double gameTimeHours) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"game_time_advanced\",\"payload\":{\"new_game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());
}

void SidecarClient::SendSessionLoad(const std::string& commitId, const std::string& saveName, const std::string& playerName) {
    SetActiveCommitId(commitId);
    std::ostringstream oss;
    oss << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":0.0,\"body\":{"
        << "\"type\":\"session_load\",\"payload\":{"
        << "\"commit_id\":\"" << EscapeJson(commitId) << "\","
        << "\"save_name\":\"" << EscapeJson(saveName) << "\"";
    if (!playerName.empty()) {
        oss << ",\"player_name\":\"" << EscapeJson(playerName) << "\"";
    }
    oss << "}}}";
    EnqueueJson(oss.str());
}

std::string SidecarClient::RequestSaveCommit(const std::string& saveName, double gameTimeHours, uint32_t timeoutMs) {
    uint64_t expectedSeq = 0;
    {
        std::lock_guard<std::mutex> lock(commitMutex_);
        expectedSeq = saveAckSeq_ + 1;
    }

    std::ostringstream oss;
    oss << std::fixed << std::setprecision(2)
        << "{\"id\":\"" << GenerateSimpleId() << "\",\"ts_game\":" << gameTimeHours << ",\"body\":{"
        << "\"type\":\"session_save\",\"payload\":{"
        << "\"save_name\":\"" << EscapeJson(saveName) << "\","
        << "\"game_time_hours\":" << gameTimeHours << "}}}";
    EnqueueJson(oss.str());

    std::unique_lock<std::mutex> lock(commitMutex_);
    commitCv_.wait_for(lock, std::chrono::milliseconds(timeoutMs), [&]() {
        return saveAckSeq_ >= expectedSeq;
    });
    return activeCommitId_;
}

void SidecarClient::HandleInboundMessage(const std::string& json) {
    if (json.find("\"debug_overlay_event\"") != std::string::npos) {
        auto cat = ExtractJsonStringField(json, "category");
        auto npc = ExtractJsonStringField(json, "npc_name");
        auto summary = ExtractJsonStringField(json, "summary");
        if (cat.empty()) cat = "life";
        if (npc.empty()) npc = "AI";
        if (!summary.empty()) {
            std::string tag = cat;
            for (auto& ch : tag) {
                ch = static_cast<char>(std::toupper(static_cast<unsigned char>(ch)));
            }
            // Avoid duplicating NPC name when summary already starts with it (e.g. triggers)
            std::string line;
            if (summary.rfind(npc, 0) == 0 || npc == "AI") {
                line = "[" + tag + "] " + summary;
            } else {
                line = "[" + tag + "] " + npc + ": " + summary;
            }
            // M24-1 (#453): UTF-8 codepoint-safe truncation so multi-byte Cyrillic/UTF-8 text
            // is never sliced mid-codepoint (producing garbled glyphs at the end of Skyrim HUD toasts).
            auto truncateUtf8 = [](const std::string& s, size_t maxCodepoints) -> std::string {
                size_t cpCount = 0;
                size_t i = 0;
                while (i < s.size()) {
                    unsigned char c = static_cast<unsigned char>(s[i]);
                    size_t charLen = 1;
                    if ((c & 0x80) == 0x00) charLen = 1;
                    else if ((c & 0xE0) == 0xC0) charLen = 2;
                    else if ((c & 0xF0) == 0xE0) charLen = 3;
                    else if ((c & 0xF8) == 0xF0) charLen = 4;
                    if (i + charLen > s.size()) break;
                    if (cpCount + 1 > maxCodepoints) {
                        return s.substr(0, i) + "...";
                    }
                    i += charLen;
                    cpCount++;
                }
                return s;
            };
            line = truncateUtf8(line, 145);
            WriteSidecarLog("[HUD] " + line);
            // M15-1 (journal#308, journal#318, journal#319): High-signal-only native Skyrim top-left HUD.
            // Routine saw/heard/life/rumor events stay in console/log and stream 100% unfiltered to
            // SSE / Companion Android App, never clogging Skyrim's slow native ShowHUDMessage queue.
            static std::atomic<int64_t> lastAssaultHudMs{0};
            bool assaultAllowed = true;
            if (cat == "assault") {
                const auto nowMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                    std::chrono::steady_clock::now().time_since_epoch()).count();
                const auto prevMs = lastAssaultHudMs.load();
                if (nowMs - prevMs < 2500) {
                    assaultAllowed = false;
                } else {
                    lastAssaultHudMs.store(nowMs);
                }
            }
            const bool isHighSignalHud = (cat == "death" || (cat == "assault" && assaultAllowed) || cat == "crime" ||
                cat == "world" || cat == "consequence" || cat == "courier" ||
                cat == "worldview" || cat == "ambient" || cat == "relationship" || cat == "memory");
            const std::string hudMsg = isHighSignalHud ? line : "";
            PostToMainThreadConsoleAndHud("SkyrimAIVoiceMod " + line, hudMsg);
        }
        return;
    }
    if (GameCommandExecutor::GetSingleton()->DispatchCommandJson(json)) {
        return;
    }
    if (json.find("\"save_commit_ack\"") != std::string::npos) {
        auto cid = ExtractJsonStringField(json, "commit_id");
        if (!cid.empty()) {
            {
                std::lock_guard<std::mutex> lock(commitMutex_);
                activeCommitId_ = cid;
                saveAckSeq_++;
            }
            commitCv_.notify_all();
            WriteSidecarLog("Received save_commit_ack: " + cid);
        }
    } else if (json.find("\"npc_speak\"") != std::string::npos) {
        auto text = ExtractJsonStringField(json, "text");
        if (!text.empty()) {
            WriteSidecarLog("NPC Speak: " + text);
            PostToMainThreadConsoleAndHud("SkyrimAIVoiceMod [AI]: " + text, text);
        }
    } else if (json.find("\"materialize_aftermath\"") != std::string::npos) {
        auto desc = ExtractJsonStringField(json, "description");
        auto loc = ExtractJsonStringField(json, "location_id");
        auto tmpl = ExtractJsonStringField(json, "template");
        std::string msg = "World Aftermath [" + tmpl + " @ " + loc + "]: " + desc;
        WriteSidecarLog(msg);
        PostToMainThreadConsoleAndHud("SkyrimAIVoiceMod [WorldSim]: " + msg, "World Event: " + desc);
    } else if (json.find("\"spawn_courier_note\"") != std::string::npos) {
        auto title = ExtractJsonStringField(json, "title");
        auto sender = ExtractJsonStringField(json, "sender");
        auto body = ExtractJsonStringField(json, "body");
        std::string hud = "Courier Note: " + title;
        std::string consoleMsg = "SkyrimAIVoiceMod [Courier from " + sender + "]: " + title + " — " + body;
        WriteSidecarLog(consoleMsg);
        PostToMainThreadConsoleAndHud(consoleMsg, hud);
    } else if (json.find("\"console_notice\"") != std::string::npos) {
        auto text = ExtractJsonStringField(json, "text");
        if (!text.empty()) {
            WriteSidecarLog("Notice: " + text);
            PostToMainThreadConsoleAndHud("SkyrimAIVoiceMod: " + text, "");
        }
    }
}

void SidecarClient::WorkerLoop() {
    while (running_.load()) {
        HINTERNET hSession = WinHttpOpen(
            L"SkyrimAIVoiceMod/1.0",
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_NO_PROXY_NAME,
            WINHTTP_NO_PROXY_BYPASS,
            0
        );
        if (!hSession) {
            std::this_thread::sleep_for(std::chrono::seconds(3));
            continue;
        }

        HINTERNET hConnect = WinHttpConnect(hSession, host_.c_str(), port_, 0);
        HINTERNET hRequest = hConnect
            ? WinHttpOpenRequest(hConnect, L"GET", path_.c_str(), nullptr, WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0)
            : nullptr;

        HINTERNET hWebSocket = nullptr;
        if (hRequest &&
            WinHttpSetOption(hRequest, WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET, nullptr, 0) &&
            WinHttpSendRequest(hRequest, WINHTTP_NO_ADDITIONAL_HEADERS, 0, WINHTTP_NO_REQUEST_DATA, 0, 0, 0) &&
            WinHttpReceiveResponse(hRequest, nullptr)) {
            hWebSocket = WinHttpWebSocketCompleteUpgrade(hRequest, 0);
        }

        if (hRequest) WinHttpCloseHandle(hRequest);

        if (!hWebSocket) {
            if (hConnect) WinHttpCloseHandle(hConnect);
            WinHttpCloseHandle(hSession);
            std::this_thread::sleep_for(std::chrono::seconds(3));
            continue;
        }

        WriteSidecarLog("Connected to Rust sidecar WebSocket (full-duplex)!");

        // Full-duplex: dedicated reader thread so WinHttpWebSocketReceive never blocks outbound sends.
        std::atomic<bool> connAlive{ true };
        std::thread reader([this, hWebSocket, &connAlive]() {
            std::vector<char> recvBuf(8192);
            std::string accum;
            while (running_.load() && connAlive.load()) {
                DWORD bytesRead = 0;
                WINHTTP_WEB_SOCKET_BUFFER_TYPE bufType = WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE;
                DWORD err = WinHttpWebSocketReceive(
                    hWebSocket,
                    recvBuf.data(),
                    static_cast<DWORD>(recvBuf.size()),
                    &bytesRead,
                    &bufType
                );
                if (err != NO_ERROR) {
                    if (connAlive.exchange(false)) {
                        VanillaAiInterceptor::GetSingleton()->ReleaseAllLeases(true);
                        WriteSidecarLog("WebSocket receive ended (err=" + std::to_string(err) + "), reconnecting...");
                    }
                    queueCv_.notify_all();
                    break;
                }
                if (bufType == WINHTTP_WEB_SOCKET_CLOSE_BUFFER_TYPE) {
                    if (connAlive.exchange(false)) {
                        WriteSidecarLog("Sidecar closed WebSocket connection.");
                    }
                    queueCv_.notify_all();
                    break;
                }
                accum.append(recvBuf.data(), bytesRead);
                if (bufType == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE) {
                    HandleInboundMessage(accum);
                    accum.clear();
                }
            }
        });

        // Writer loop: drains outbound queue immediately without waiting for server replies.
        while (running_.load() && connAlive.load()) {
            std::string toSend;
            {
                std::unique_lock<std::mutex> lock(queueMutex_);
                queueCv_.wait_for(lock, std::chrono::milliseconds(100), [&]() {
                    return !sendQueue_.empty() || !running_.load() || !connAlive.load();
                });
                if (!running_.load() || !connAlive.load()) {
                    break;
                }
                if (!sendQueue_.empty()) {
                    toSend = std::move(sendQueue_.front());
                    sendQueue_.pop();
                }
            }
            if (!toSend.empty()) {
                DWORD err = WinHttpWebSocketSend(
                    hWebSocket,
                    WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                    toSend.data(),
                    static_cast<DWORD>(toSend.size())
                );
                if (err != NO_ERROR) {
                    connAlive.store(false);
                    WriteSidecarLog("WebSocket send failed (err=" + std::to_string(err) + "), reconnecting...");
                    break;
                }
            }
        }

        connAlive.store(false);
        WinHttpWebSocketClose(hWebSocket, WINHTTP_WEB_SOCKET_SUCCESS_CLOSE_STATUS, nullptr, 0);
        WinHttpCloseHandle(hWebSocket);
        if (reader.joinable()) {
            reader.join();
        }
        if (hConnect) WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);

        if (running_.load()) {
            std::this_thread::sleep_for(std::chrono::seconds(2));
        }
    }
}
