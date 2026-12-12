#pragma once
#include "SettingsManager.h"
#include "NPCTracker.h"
#include "AttentionController.h"

class VoiceModeManager {
public:
    static VoiceModeManager* GetSingleton();
    
    // Инициализация менеджера
    void Initialize();
    
    // Обновление (вызывается каждый кадр или периодически)
    void Update();
    
    // Включить/выключить режим голосового взаимодействия
    void EnableVoiceMode(bool enable);
    
    // Получить статус режима
    bool IsVoiceModeActive() const { 
        return SettingsManager::GetSingleton()->IsVoiceModeEnabled(); 
    }
    
private:
    VoiceModeManager() = default;
    VoiceModeManager(const VoiceModeManager&) = delete;
    VoiceModeManager& operator=(const VoiceModeManager&) = delete;
    
    bool initialized = false;
    
    // Периодическое обновление (каждые N миллисекунд)
    float updateInterval = 0.5f;  // Обновление каждые 0.5 секунды
    float lastUpdateTime = 0.0f;
};

