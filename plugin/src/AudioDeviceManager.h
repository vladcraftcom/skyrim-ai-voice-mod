#pragma once
#include <string>
#include <vector>
#include <cstdint>

// Структура для хранения информации об аудиоустройстве
struct AudioDeviceInfo {
    std::string deviceId;        // Уникальный идентификатор устройства
    std::string deviceName;       // Имя устройства (для отображения)
    bool isDefault;               // Является ли устройство устройством по умолчанию
    uint32_t channels;            // Количество каналов
    uint32_t sampleRate;         // Частота дискретизации
    
    AudioDeviceInfo() : isDefault(false), channels(0), sampleRate(0) {}
    AudioDeviceInfo(const std::string& id, const std::string& name, bool def = false)
        : deviceId(id), deviceName(name), isDefault(def), channels(0), sampleRate(0) {}
};

class AudioDeviceManager {
public:
    static AudioDeviceManager* GetSingleton();
    
    // Получить список всех доступных входных аудиоустройств (микрофонов)
    std::vector<AudioDeviceInfo> GetAvailableInputDevices();
    
    // Получить информацию об устройстве по ID
    AudioDeviceInfo GetDeviceInfo(const std::string& deviceId);
    
    // Получить устройство по умолчанию
    AudioDeviceInfo GetDefaultInputDevice();
    
    // Проверить, доступно ли устройство
    bool IsDeviceAvailable(const std::string& deviceId);
    
    // Обновить список устройств (вызывать при изменении подключенных устройств)
    void RefreshDeviceList();
    
    // Инициализация (вызывать при загрузке плагина)
    void Initialize();

    // M38-2 (journal#700, #703): Real PC Push-to-Talk 16kHz 16-bit mono WAV capture (WinMM)
    bool StartPttCapture();
    std::vector<uint8_t> StopPttCaptureAndBuildWav();
    bool IsPttRecording() const;
    bool PostPttWavToSidecar(
        const std::vector<uint8_t>& wavBytes,
        std::string* outResponse = nullptr,
        const std::string& artifactId = "");

    // M38-2: Sony DualSense (VID 0x054C, PID 0x0CE6/0x0DF2) Mute/Mic button Raw Input monitor
    void StartDualSenseMicMonitor();
    bool IsDualSenseMicHeld() const;

    // Silent no-op (beep removed per user playtest feedback, journal#714)
    void PlayPttCue(bool starting);

    // 50%-translucent Skyrim-crosshair-colored PNG microphone HUD overlay under the center crosshair
    void SetMicHudOverlayVisible(bool visible);
    
private:
    AudioDeviceManager() = default;
    AudioDeviceManager(const AudioDeviceManager&) = delete;
    AudioDeviceManager& operator=(const AudioDeviceManager&) = delete;
    
    std::vector<AudioDeviceInfo> inputDevices;
    bool initialized = false;
    
    // Внутренняя функция для получения устройств (реализация зависит от платформы)
    void EnumerateInputDevices();
};

