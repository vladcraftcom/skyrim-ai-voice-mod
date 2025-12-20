#include "RE/Skyrim.h"
#include "SKSE/SKSE.h"
#include "DialogueListener.h"
#include "RE/S/ScriptEventSourceHolder.h"
#include <fstream>
#include <filesystem>
#include <functional>
#include <memory>

using namespace SKSE;
using namespace RE;
using namespace std::literals;

namespace {
    void WriteDebugFile(const std::string& message) {
        try {
            auto path = std::filesystem::path(std::getenv("USERPROFILE"));
            path /= "Documents";
            path /= "My Games";
            path /= "Skyrim Special Edition GOG";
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
    
    // Регистрируемся на события активации NPC
    auto* scriptEventSource = RE::ScriptEventSourceHolder::GetSingleton();
    if (scriptEventSource) {
        scriptEventSource->GetEventSource<RE::TESActivateEvent>()->AddEventSink(DialogueListener::GetSingleton());
        WriteDebugFile("DialogueListener registered for TESActivateEvent");
    } else {
        WriteDebugFile("WARNING: Failed to get ScriptEventSourceHolder");
    }
    
    // Регистрируемся на сообщение kDataLoaded для вывода в консоль после загрузки игры
    auto* messaging = GetMessagingInterface();
    if (messaging) {
        messaging->RegisterListener([](MessagingInterface::Message* a_msg) {
            if (a_msg->type == MessagingInterface::kDataLoaded) {
                // Выводим в консоль игры, что плагин загружен
                auto* console = RE::ConsoleLog::GetSingleton();
                if (console) {
                    console->Print("========================================");
                    console->Print("SkyrimAIVoiceMod: Plugin loaded!");
                    console->Print("SkyrimAIVoiceMod: DialogueListener registered");
                    console->Print("Waiting for dialogue events...");
                    console->Print("========================================");
                    WriteDebugFile("Console messages printed (via kDataLoaded)");
                } else {
                    WriteDebugFile("WARNING: Console not available in kDataLoaded");
                }
                
                // Периодическая проверка убрана - она создавала бесконечный цикл
                // Вместо этого проверяем выбор опции при закрытии диалогового меню
                WriteDebugFile("kDataLoaded: Dialogue check will be performed on menu close");
            }
        });
        WriteDebugFile("Registered for kDataLoaded message");
    } else {
        WriteDebugFile("WARNING: Failed to get MessagingInterface");
    }
    
    WriteDebugFile("SKSEPlugin_Load completed successfully");
    return true;
}

