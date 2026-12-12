#include "SettingsMenu.h"
#include "SettingsManager.h"
#include "AudioDeviceManager.h"
#include "RE/M/MessageBoxData.h"
#include "RE/U/UIMessageQueue.h"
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

SettingsMenu* SettingsMenu::GetSingleton() {
    static SettingsMenu instance;
    return &instance;
}

void SettingsMenu::ShowConsoleMessage(const std::string& message) {
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print(message.c_str());
    }
}

void SettingsMenu::ShowWelcomeMessage() {
    if (welcomeShown) {
        return;
    }
    
    welcomeShown = true;
    
    // Показываем приветственное сообщение в консоли
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        console->Print("Skyrim AI Voice Mod: Plugin loaded!");
        console->Print("Available commands:");
        console->Print("  /aivoice_enable   - Enable voice mode");
        console->Print("  /aivoice_disable  - Disable voice mode");
        console->Print("  /aivoice_status   - Show current status");
        console->Print("  /aivoice_devices  - List audio devices");
    }
}

void SettingsMenu::OpenSettingsMenu() {
    if (menuOpen) {
        return;  // Меню уже открыто
    }
    
    menuOpen = true;
    
    auto* console = RE::ConsoleLog::GetSingleton();
    if (!console) {
        WriteDebugFile("SettingsMenu: ERROR - Console not available");
        menuOpen = false;
        return;
    }
    
    auto* settings = SettingsManager::GetSingleton();
    auto* audioManager = AudioDeviceManager::GetSingleton();
    
    // Показываем меню настроек в консоли
    // В будущем можно заменить на кастомное UI окно
    console->Print("========================================");
    console->Print("Skyrim AI Voice Mod - Settings");
    console->Print("========================================");
    console->Print("");
    console->Print("Voice Mode Settings:");
    console->Print(settings->IsVoiceModeEnabled() ? "  Voice Mode: [ENABLED]" : "  Voice Mode: [DISABLED]");
    
    std::stringstream ss;
    ss << "  Tracking Radius: " << settings->GetTrackingRadius();
    console->Print(ss.str().c_str());
    
    ss.str("");
    ss << "  Max Tracked NPCs: " << settings->GetMaxTrackedNPCs();
    console->Print(ss.str().c_str());
    
    console->Print("");
    console->Print("Audio Device Settings:");
    if (settings->UseDefaultInputDevice()) {
        console->Print("  Using: DEFAULT input device");
    } else {
        ss.str("");
        ss << "  Using: " << settings->GetSelectedInputDeviceName();
        console->Print(ss.str().c_str());
    }
    
    ss.str("");
    ss << "  Device ID: " << settings->GetSelectedInputDeviceId();
    console->Print(ss.str().c_str());
    
    console->Print("");
    console->Print("Available Commands:");
    console->Print("  /aivoice_enable   - Enable voice mode");
    console->Print("  /aivoice_disable  - Disable voice mode");
    console->Print("  /aivoice_status   - Show status");
    console->Print("  /aivoice_devices  - List audio devices");
    console->Print("  /aivoicesettings  - Open this menu");
    console->Print("");
    console->Print("Note: Full UI menu coming soon!");
    console->Print("========================================");
    
    WriteDebugFile("SettingsMenu: Settings menu opened");
}

void SettingsMenu::CloseSettingsMenu() {
    if (!menuOpen) {
        return;
    }
    
    menuOpen = false;
    WriteDebugFile("SettingsMenu: Settings menu closed");
}

void SettingsMenu::Update() {
    // Обновление меню (если нужно)
    // Пока что ничего не делаем, так как используем консоль
}

