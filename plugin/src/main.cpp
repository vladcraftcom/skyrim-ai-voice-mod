#include "RE/Skyrim.h"
#include "SKSE/SKSE.h"
#include "DialogueListener.h"
#include "VoiceModeManager.h"
#include "SettingsManager.h"
#include "AudioDeviceManager.h"
#include "SettingsMenu.h"
#include "SidecarClient.h"
#include "GameCommandExecutor.h"
#include "WorldEventListener.h"
#include "PerceptionPoller.h"
#include "RE/C/Calendar.h"
#include "RE/S/ScriptEventSourceHolder.h"
#include <fstream>
#include <filesystem>
#include <functional>
#include <memory>
#include <thread>
#include <chrono>

using namespace SKSE;
using namespace RE;
using namespace std::literals;

namespace {
    void WriteDebugFile(const std::string& message) {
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
                file << message << std::endl;
                file.close();
            }
        } catch (...) {
            // Игнорируем ошибки записи
        }
    }
    constexpr std::uint32_t kSerializationUniqueID = 'SAIV';
    constexpr std::uint32_t kCommitRecordType = 'CMIT';
    constexpr std::uint32_t kCommitRecordVersion = 1;

    void OnSaveGame(SKSE::SerializationInterface* a_intfc) {
        double gameHours = 0.0;
        if (auto* cal = RE::Calendar::GetSingleton()) {
            gameHours = static_cast<double>(cal->GetHoursPassed());
        }
        std::string commitId = SidecarClient::GetSingleton()->RequestSaveCommit("SkyrimSave", gameHours, 800);
        if (!commitId.empty()) {
            a_intfc->WriteRecord(kCommitRecordType, kCommitRecordVersion, commitId.data(), static_cast<std::uint32_t>(commitId.size()));
            WriteDebugFile("OnSaveGame: persisted commit_id=" + commitId + " into .skse co-save");
        } else {
            WriteDebugFile("OnSaveGame: no active commit_id (sidecar offline or uninitialized)");
        }
    }

    std::string GetPlayerCharacterName() {
        if (auto* player = RE::PlayerCharacter::GetSingleton()) {
            const char* name = player->GetName();
            if (name && name[0] != '\0') {
                return std::string(name);
            }
        }
        return "";
    }

    void OnLoadGame(SKSE::SerializationInterface* a_intfc) {
        std::uint32_t type = 0, version = 0, length = 0;
        while (a_intfc->GetNextRecordInfo(type, version, length)) {
            if (type == kCommitRecordType && version == kCommitRecordVersion && length > 0 && length <= 128) {
                std::string commitId(length, '\0');
                if (a_intfc->ReadRecordData(commitId.data(), length) == length) {
                    const std::string playerName = GetPlayerCharacterName();
                    WriteDebugFile("OnLoadGame: restored commit_id=" + commitId + " player_name=" + playerName + " from .skse co-save");
                    SidecarClient::GetSingleton()->SendSessionLoad(commitId, "SkyrimSave", playerName);
                }
            }
        }
    }

    void OnRevertGame(SKSE::SerializationInterface*) {
        SidecarClient::GetSingleton()->SetActiveCommitId("");
        WriteDebugFile("OnRevertGame: cleared active commit_id");
    }
}

SKSEPluginInfo(
    .Version = { 1, 0, 0, 0 },
    .Name = "SkyrimAIVoiceMod"sv,
    .Author = "madwh"sv,
    .StructCompatibility = StructCompatibility::Independent,
    .RuntimeCompatibility = VersionIndependence::AddressLibrary
)

SKSEPluginLoad(const LoadInterface* a_skse) {
    WriteDebugFile("SKSEPlugin_Load called");
    
    Init(a_skse);
    WriteDebugFile("SKSE::Init completed");
    
    auto* ui = UI::GetSingleton();
    if (ui) {
        ui->AddEventSink<MenuOpenCloseEvent>(DialogueListener::GetSingleton());
        WriteDebugFile("DialogueListener registered for MenuOpenCloseEvent");
    } else {
        WriteDebugFile("ERROR: Failed to get UI singleton");
        return false;
    }
    
    // Регистрируемся на события активации NPC и полные мировые события (M2-5)
    auto* scriptEventSource = RE::ScriptEventSourceHolder::GetSingleton();
    if (scriptEventSource) {
        scriptEventSource->GetEventSource<RE::TESActivateEvent>()->AddEventSink(DialogueListener::GetSingleton());
        WriteDebugFile("DialogueListener registered for TESActivateEvent");
        WorldEventListener::GetSingleton()->RegisterAll();
        WriteDebugFile("WorldEventListener registered (Hit, Death, Combat, Quest, Container, CellLoaded)");
    } else {
        WriteDebugFile("WARNING: Failed to get ScriptEventSourceHolder");
    }
    
    // Инициализируем AudioDeviceManager (для получения списка аудиоустройств + DualSense Mic PTT)
    auto* audioDeviceManager = AudioDeviceManager::GetSingleton();
    audioDeviceManager->Initialize();
    audioDeviceManager->StartDualSenseMicMonitor();
    DialogueListener::GetSingleton()->StartMicHotkeyWatcher();
    WriteDebugFile("AudioDeviceManager + DualSense Mic + Hold-V PTT initialized");
    
    // Инициализируем SettingsManager (загружает настройки, включая выбранное аудиоустройство)
    auto* settingsManager = SettingsManager::GetSingleton();
    settingsManager->LoadSettings();
    WriteDebugFile("SettingsManager initialized and settings loaded");
    
    // Инициализируем VoiceModeManager
    auto* voiceModeManager = VoiceModeManager::GetSingleton();
    voiceModeManager->Initialize();
    WriteDebugFile("VoiceModeManager initialized");

    // Install BookMenu dynamic letter text hook for courier notes (M17)
    GameCommandExecutor::GetSingleton()->InstallHooks();
    WriteDebugFile("GameCommandExecutor hooks installed");

    // Запускаем фоновый WebSocket клиент к Rust sidecar (ws://127.0.0.1:17420/ws/game)
    SidecarClient::GetSingleton()->Start(L"127.0.0.1", 17420, L"/ws/game");

    // Регистрируем сериализацию в .skse co-save для хранения commit_id графа знаний (journal#3)
    if (auto* serialization = GetSerializationInterface()) {
        serialization->SetUniqueID(kSerializationUniqueID);
        serialization->SetSaveCallback(OnSaveGame);
        serialization->SetLoadCallback(OnLoadGame);
        serialization->SetRevertCallback(OnRevertGame);
        WriteDebugFile("SKSE SerializationInterface registered (SAIV co-save commit_id)");
    }

    // Регистрируемся на сообщения SKSE (kDataLoaded, kNewGame)
    auto* messaging = GetMessagingInterface();
    if (messaging) {
        messaging->RegisterListener([](MessagingInterface::Message* a_msg) {
            if (a_msg->type == MessagingInterface::kDataLoaded) {
                WriteDebugFile("kDataLoaded: Game data loaded, showing welcome message");
                auto* settingsMenu = SettingsMenu::GetSingleton();
                settingsMenu->ShowWelcomeMessage();
                PerceptionPoller::GetSingleton()->Start(1500);
                WriteDebugFile("Welcome message shown + PerceptionPoller started (1500ms)");
            } else if (a_msg->type == MessagingInterface::kNewGame) {
                WriteDebugFile("kNewGame: notifying Rust sidecar");
                SidecarClient::GetSingleton()->SendNewGame();
            } else if (a_msg->type == MessagingInterface::kPreLoadGame) {
                WriteDebugFile("kPreLoadGame: clearing active commit_id before save load");
                SidecarClient::GetSingleton()->SetActiveCommitId("");
            } else if (a_msg->type == MessagingInterface::kPostLoadGame) {
                const bool loadSuccess = a_msg->data != nullptr;
                if (loadSuccess) {
                    const std::string restoredCommit = SidecarClient::GetSingleton()->GetActiveCommitId();
                    if (restoredCommit.empty()) {
                        const std::string playerName = GetPlayerCharacterName();
                        WriteDebugFile("kPostLoadGame: vanilla/co-save-less save loaded -> sending SessionLoad (player_name=" + playerName + ")");
                        SidecarClient::GetSingleton()->SendSessionLoad("", "SkyrimSave", playerName);
                    } else {
                        WriteDebugFile("kPostLoadGame: co-save commit_id already restored (" + restoredCommit + ")");
                    }
                }
            }
        });
        WriteDebugFile("Registered for kDataLoaded and kNewGame messages");
    } else {
        WriteDebugFile("WARNING: Failed to get MessagingInterface");
    }
    
    WriteDebugFile("SKSEPlugin_Load completed successfully");
    return true;
}

