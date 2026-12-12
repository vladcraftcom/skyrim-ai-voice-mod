#include "ConsoleCommands.h"
#include "VoiceModeManager.h"
#include "SettingsManager.h"
#include "NPCTracker.h"
#include "AudioDeviceManager.h"
#include "SettingsMenu.h"
#include "SKSE/Logger.h"
#include "RE/C/CommandTable.h"
#include <fstream>
#include <filesystem>
#include <sstream>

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
}

ConsoleCommands* ConsoleCommands::GetSingleton() {
    static ConsoleCommands instance;
    return &instance;
}

void ConsoleCommands::EnableVoiceModeCommand(
    const RE::SCRIPT_PARAMETER*,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    auto* manager = VoiceModeManager::GetSingleton();
    manager->EnableVoiceMode(true);
    
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print("SkyrimAIVoiceMod: Voice mode ENABLED");
    }
    
    WriteDebugFile("ConsoleCommand: Voice mode enabled");
    SKSE::log::info("ConsoleCommand: Voice mode enabled");
}

void ConsoleCommands::DisableVoiceModeCommand(
    const RE::SCRIPT_PARAMETER*,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    auto* manager = VoiceModeManager::GetSingleton();
    manager->EnableVoiceMode(false);
    
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print("SkyrimAIVoiceMod: Voice mode DISABLED");
    }
    
    WriteDebugFile("ConsoleCommand: Voice mode disabled");
    SKSE::log::info("ConsoleCommand: Voice mode disabled");
}

void ConsoleCommands::VoiceModeStatusCommand(
    const RE::SCRIPT_PARAMETER*,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    auto* settings = SettingsManager::GetSingleton();
    auto* tracker = NPCTracker::GetSingleton();
    auto* audioManager = AudioDeviceManager::GetSingleton();
    
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print("========================================");
        console->Print("SkyrimAIVoiceMod Status:");
        console->Print(settings->IsVoiceModeEnabled() ? "  Voice Mode: ENABLED" : "  Voice Mode: DISABLED");
        
        std::stringstream ss;
        ss << "  Tracking Radius: " << settings->GetTrackingRadius();
        console->Print(ss.str().c_str());
        
        ss.str("");
        ss << "  Max Tracked NPCs: " << settings->GetMaxTrackedNPCs();
        console->Print(ss.str().c_str());
        
        ss.str("");
        ss << "  Currently Tracked: " << tracker->GetTrackedCount();
        console->Print(ss.str().c_str());
        
        console->Print("");
        console->Print("Audio Device Settings:");
        if (settings->UseDefaultInputDevice()) {
            console->Print("  Using: DEFAULT device");
        } else {
            ss.str("");
            ss << "  Using: " << settings->GetSelectedInputDeviceName();
            console->Print(ss.str().c_str());
        }
        
        ss.str("");
        ss << "  Device ID: " << settings->GetSelectedInputDeviceId();
        console->Print(ss.str().c_str());
        
        console->Print("========================================");
    }
    
    WriteDebugFile("ConsoleCommand: Status requested");
    SKSE::log::info("ConsoleCommand: Status requested");
}

void ConsoleCommands::ListAudioDevicesCommand(
    const RE::SCRIPT_PARAMETER*,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    auto* audioManager = AudioDeviceManager::GetSingleton();
    auto devices = audioManager->GetAvailableInputDevices();
    
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print("========================================");
        console->Print("Available Audio Input Devices:");
        
        for (size_t i = 0; i < devices.size(); ++i) {
            std::stringstream ss;
            ss << "  [" << i << "] " << devices[i].deviceName;
            if (devices[i].isDefault) {
                ss << " (DEFAULT)";
            }
            console->Print(ss.str().c_str());
            
            ss.str("");
            ss << "      ID: " << devices[i].deviceId;
            console->Print(ss.str().c_str());
            
            if (devices[i].sampleRate > 0) {
                ss.str("");
                ss << "      Sample Rate: " << devices[i].sampleRate << " Hz, Channels: " << devices[i].channels;
                console->Print(ss.str().c_str());
            }
        }
        
        console->Print("========================================");
        console->Print("Use 'saivm_setdevice <index>' to select a device");
    }
    
    WriteDebugFile("ConsoleCommand: List audio devices requested");
    SKSE::log::info("ConsoleCommand: List audio devices requested");
}

void ConsoleCommands::SetAudioDeviceCommand(
    const RE::SCRIPT_PARAMETER* params,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    // Параметр: индекс устройства или "default"
    // Пока что оставляем заглушку, так как регистрация команд не реализована
    // В будущем можно будет вызывать через: saivm_setdevice 0 или saivm_setdevice default
    
    // Пример использования (когда команды будут зарегистрированы):
    // if (params && params[0].type == RE::SCRIPT_PARAM_TYPE::kInt) {
    //     int index = static_cast<int>(params[0].data.i);
    //     auto* settings = SettingsManager::GetSingleton();
    //     if (index == -1) {
    //         settings->SetDefaultInputDevice();
    //     } else {
    //         settings->SetInputDeviceByIndex(index);
    //     }
    // }
    
    WriteDebugFile("ConsoleCommand: Set audio device (not fully implemented yet)");
    SKSE::log::info("ConsoleCommand: Set audio device (not fully implemented yet)");
}

void ConsoleCommands::OpenSettingsMenuCommand(
    const RE::SCRIPT_PARAMETER*,
    const char*,
    RE::SCRIPT_FUNCTION::ScriptData*,
    RE::TESObjectREFR*,
    RE::TESObjectREFR*,
    RE::Script*,
    RE::ScriptLocals*,
    double&,
    std::uint32_t&
) {
    auto* settingsMenu = SettingsMenu::GetSingleton();
    settingsMenu->OpenSettingsMenu();
    
    WriteDebugFile("ConsoleCommand: Settings menu opened via /aivoicesettings");
    SKSE::log::info("ConsoleCommand: Settings menu opened via /aivoicesettings");
}

void ConsoleCommands::RegisterCommands() {
    // Регистрация консольной команды /aivoicesettings
    // Прямая регистрация через CommandTable не работает надёжно
    // Используем альтернативный подход - перехватываем команду через события
    
    WriteDebugFile("ConsoleCommands: Attempting to register /aivoicesettings command");
    SKSE::log::info("ConsoleCommands: Attempting to register /aivoicesettings command");
    
    // Проверяем, не зарегистрирована ли команда уже
    auto* existingCommand = RE::SCRIPT_FUNCTION::LocateConsoleCommand("aivoicesettings");
    if (existingCommand) {
        WriteDebugFile("ConsoleCommands: Command /aivoicesettings already exists");
        SKSE::log::info("ConsoleCommands: Command /aivoicesettings already registered");
        return;
    }
    
    // Пробуем использовать более простой подход - создать команду через существующий механизм
    // Но для этого нужно знать правильную структуру CommandTable
    
    // Альтернативный подход: используем перехват через ConsoleInputHandler
    // который будет проверять ввод при закрытии консоли
    
    WriteDebugFile("ConsoleCommands: Command registration via CommandTable failed");
    WriteDebugFile("ConsoleCommands: Using fallback - command will be handled via ConsoleInputHandler");
    SKSE::log::warn("ConsoleCommands: Direct CommandTable registration not available");
    SKSE::log::info("ConsoleCommands: Command /aivoicesettings will be handled via input interception");
    
    // Пока что команда будет обрабатываться через ConsoleInputHandler
    // который проверяет ввод при закрытии консоли
}

