#include "VoiceModeManager.h"
#include "SKSE/Logger.h"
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

VoiceModeManager* VoiceModeManager::GetSingleton() {
    static VoiceModeManager instance;
    return &instance;
}

void VoiceModeManager::Initialize() {
    if (initialized) {
        return;
    }
    
    auto* settings = SettingsManager::GetSingleton();
    settings->LoadSettings();
    
    initialized = true;
    WriteDebugFile("VoiceModeManager: Initialized");
    SKSE::log::info("VoiceModeManager: Initialized");
}

void VoiceModeManager::Update() {
    if (!initialized) {
        return;
    }
    
    auto* settings = SettingsManager::GetSingleton();
    if (!settings->IsVoiceModeEnabled()) {
        return;
    }
    
    // Обновляем внимание NPC
    auto* attentionController = AttentionController::GetSingleton();
    attentionController->UpdateAllNPCsAttention();
}

void VoiceModeManager::EnableVoiceMode(bool enable) {
    auto* settings = SettingsManager::GetSingleton();
    settings->SetVoiceModeEnabled(enable);
    
    if (!enable) {
        // Очищаем все внимание при выключении режима
        auto* attentionController = AttentionController::GetSingleton();
        attentionController->ClearAllAttention();
        
        auto* tracker = NPCTracker::GetSingleton();
        tracker->ClearTrackedNPCs();
    }
    
    std::string status = enable ? "enabled" : "disabled";
    WriteDebugFile("VoiceModeManager: Voice mode " + status);
    SKSE::log::info("VoiceModeManager: Voice mode {}", status);
}

