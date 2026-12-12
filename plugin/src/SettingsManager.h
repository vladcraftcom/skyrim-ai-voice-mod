#pragma once
#include <string>
#include <cstdint>

class SettingsManager {
public:
    static SettingsManager* GetSingleton();
    
    // Настройки трекинга NPC
    bool IsVoiceModeEnabled() const { return voiceModeEnabled; }
    void SetVoiceModeEnabled(bool enabled) { voiceModeEnabled = enabled; }
    
    float GetTrackingRadius() const { return trackingRadius; }
    void SetTrackingRadius(float radius) { trackingRadius = radius; }
    
    uint32_t GetMaxTrackedNPCs() const { return maxTrackedNPCs; }
    void SetMaxTrackedNPCs(uint32_t count) { maxTrackedNPCs = count; }
    
    // Настройки аудиоустройства
    std::string GetSelectedInputDeviceId() const { return selectedInputDeviceId; }
    void SetSelectedInputDeviceId(const std::string& deviceId) { 
        selectedInputDeviceId = deviceId; 
        SaveSettings();  // Автоматически сохраняем при изменении
    }
    
    std::string GetSelectedInputDeviceName() const { return selectedInputDeviceName; }
    void SetSelectedInputDeviceName(const std::string& deviceName) { 
        selectedInputDeviceName = deviceName; 
        SaveSettings();  // Автоматически сохраняем при изменении
    }
    
    // Использовать ли устройство по умолчанию
    bool UseDefaultInputDevice() const { return useDefaultInputDevice; }
    void SetUseDefaultInputDevice(bool useDefault) { 
        useDefaultInputDevice = useDefault; 
        SaveSettings();  // Автоматически сохраняем при изменении
    }
    
    // Установить устройство по индексу из списка доступных
    bool SetInputDeviceByIndex(size_t index);
    
    // Установить устройство по умолчанию
    void SetDefaultInputDevice();
    
    // Сохранение/загрузка настроек (позже реализуем через файл)
    void SaveSettings();
    void LoadSettings();
    
private:
    SettingsManager() = default;
    SettingsManager(const SettingsManager&) = delete;
    SettingsManager& operator=(const SettingsManager&) = delete;
    
    bool voiceModeEnabled = false;              // Включен ли режим голосового взаимодействия
    float trackingRadius = 2000.0f;              // Радиус поиска NPC (в единицах игры, ~2000 = ~20 метров)
    uint32_t maxTrackedNPCs = 5;                // Максимальное количество отслеживаемых NPC
    
    // Настройки аудиоустройства
    std::string selectedInputDeviceId;           // ID выбранного входного аудиоустройства
    std::string selectedInputDeviceName;        // Имя выбранного устройства (для отображения)
    bool useDefaultInputDevice = true;           // Использовать ли устройство по умолчанию
};

