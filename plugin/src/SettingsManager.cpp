#include "SettingsManager.h"
#include "AudioDeviceManager.h"
// НЕ включаем SKSE/Logger.h здесь, так как он может конфликтовать
// Используем только WriteDebugFile для логирования
#include <fstream>
#include <filesystem>
#include <sstream>
#include <algorithm>

namespace {
    std::filesystem::path GetSettingsPath() {
        auto path = std::filesystem::path(std::getenv("USERPROFILE"));
        path /= "Documents";
        path /= "My Games";
        path /= "Skyrim Special Edition";
        path /= "SKSE";
        path /= "Plugins";
        std::filesystem::create_directories(path);
        path /= "SkyrimAIVoiceMod_Settings.ini";
        return path;
    }
    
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

SettingsManager* SettingsManager::GetSingleton() {
    static SettingsManager instance;
    return &instance;
}

void SettingsManager::SaveSettings() {
    try {
        auto path = GetSettingsPath();
        std::ofstream file(path);
        
        if (file.is_open()) {
            file << "[VoiceMode]\n";
            file << "Enabled=" << (voiceModeEnabled ? "1" : "0") << "\n";
            file << "TrackingRadius=" << trackingRadius << "\n";
            file << "MaxTrackedNPCs=" << maxTrackedNPCs << "\n";
            file << "\n";
            file << "[AudioDevice]\n";
            file << "UseDefault=" << (useDefaultInputDevice ? "1" : "0") << "\n";
            file << "DeviceId=" << selectedInputDeviceId << "\n";
            file << "DeviceName=" << selectedInputDeviceName << "\n";
            
            file.close();
            std::stringstream msg;
            msg << "SettingsManager: Settings saved to " << path.string();
            WriteDebugFile(msg.str());
        } else {
            std::stringstream msg;
            msg << "SettingsManager: ERROR - Failed to open settings file for writing: " << path.string();
            WriteDebugFile(msg.str());
        }
    } catch (const std::exception& e) {
        std::stringstream msg;
        msg << "SettingsManager: ERROR - Exception while saving settings: " << e.what();
        WriteDebugFile(msg.str());
    }
}

void SettingsManager::LoadSettings() {
    try {
        auto path = GetSettingsPath();
        
        if (!std::filesystem::exists(path)) {
            // Если файл не существует, используем настройки по умолчанию
            // И устанавливаем устройство по умолчанию
            auto* audioManager = AudioDeviceManager::GetSingleton();
            audioManager->Initialize();
            auto defaultDevice = audioManager->GetDefaultInputDevice();
            if (!defaultDevice.deviceId.empty()) {
                selectedInputDeviceId = defaultDevice.deviceId;
                selectedInputDeviceName = defaultDevice.deviceName;
                useDefaultInputDevice = true;
            }
            WriteDebugFile("SettingsManager: Settings file not found, using defaults");
            return;
        }
        
        std::ifstream file(path);
        if (!file.is_open()) {
            std::stringstream msg;
            msg << "SettingsManager: WARNING - Failed to open settings file: " << path.string();
            WriteDebugFile(msg.str());
            return;
        }
        
        std::string line;
        std::string currentSection;
        
        while (std::getline(file, line)) {
            // Удаляем пробелы в начале и конце
            line.erase(0, line.find_first_not_of(" \t"));
            line.erase(line.find_last_not_of(" \t") + 1);
            
            // Пропускаем пустые строки и комментарии
            if (line.empty() || line[0] == ';' || line[0] == '#') {
                continue;
            }
            
            // Проверяем секцию
            if (line[0] == '[' && line.back() == ']') {
                currentSection = line.substr(1, line.length() - 2);
                continue;
            }
            
            // Парсим ключ=значение
            size_t eqPos = line.find('=');
            if (eqPos == std::string::npos) {
                continue;
            }
            
            std::string key = line.substr(0, eqPos);
            std::string value = line.substr(eqPos + 1);
            
            // Удаляем пробелы из ключа и значения
            key.erase(0, key.find_first_not_of(" \t"));
            key.erase(key.find_last_not_of(" \t") + 1);
            value.erase(0, value.find_first_not_of(" \t"));
            value.erase(value.find_last_not_of(" \t") + 1);
            
            if (currentSection == "VoiceMode") {
                if (key == "Enabled") {
                    voiceModeEnabled = (value == "1" || value == "true");
                } else if (key == "TrackingRadius") {
                    trackingRadius = std::stof(value);
                } else if (key == "MaxTrackedNPCs") {
                    maxTrackedNPCs = std::stoul(value);
                }
            } else if (currentSection == "AudioDevice") {
                if (key == "UseDefault") {
                    useDefaultInputDevice = (value == "1" || value == "true");
                } else if (key == "DeviceId") {
                    selectedInputDeviceId = value;
                } else if (key == "DeviceName") {
                    selectedInputDeviceName = value;
                }
            }
        }
        
        file.close();
        
        // Проверяем, что выбранное устройство все еще доступно
        if (!useDefaultInputDevice && !selectedInputDeviceId.empty()) {
            auto* audioManager = AudioDeviceManager::GetSingleton();
            audioManager->Initialize();
            if (!audioManager->IsDeviceAvailable(selectedInputDeviceId)) {
                // Устройство больше не доступно, переключаемся на устройство по умолчанию
                auto defaultDevice = audioManager->GetDefaultInputDevice();
                if (!defaultDevice.deviceId.empty()) {
                    selectedInputDeviceId = defaultDevice.deviceId;
                    selectedInputDeviceName = defaultDevice.deviceName;
                    useDefaultInputDevice = true;
                    WriteDebugFile("SettingsManager: WARNING - Selected audio device no longer available, switched to default");
                }
            }
        } else if (useDefaultInputDevice) {
            // Обновляем информацию об устройстве по умолчанию
            auto* audioManager = AudioDeviceManager::GetSingleton();
            audioManager->Initialize();
            auto defaultDevice = audioManager->GetDefaultInputDevice();
            if (!defaultDevice.deviceId.empty()) {
                selectedInputDeviceId = defaultDevice.deviceId;
                selectedInputDeviceName = defaultDevice.deviceName;
            }
        }
        
        std::stringstream msg;
        msg << "SettingsManager: Settings loaded from " << path.string();
        WriteDebugFile(msg.str());
    } catch (const std::exception& e) {
        std::stringstream msg;
        msg << "SettingsManager: ERROR - Exception while loading settings: " << e.what();
        WriteDebugFile(msg.str());
    }
}

bool SettingsManager::SetInputDeviceByIndex(size_t index) {
    auto* audioManager = AudioDeviceManager::GetSingleton();
    audioManager->Initialize();
    
    auto devices = audioManager->GetAvailableInputDevices();
    if (index >= devices.size()) {
        std::stringstream msg;
        msg << "SettingsManager: ERROR - Invalid device index: " << index << " (available: " << devices.size() << ")";
        WriteDebugFile(msg.str());
        return false;
    }
    
    const auto& device = devices[index];
    selectedInputDeviceId = device.deviceId;
    selectedInputDeviceName = device.deviceName;
    useDefaultInputDevice = device.isDefault;
    
    SaveSettings();
    
    std::stringstream msg;
    msg << "SettingsManager: Selected audio device: " << device.deviceName << " (ID: " << device.deviceId << ")";
    WriteDebugFile(msg.str());
    return true;
}

void SettingsManager::SetDefaultInputDevice() {
    auto* audioManager = AudioDeviceManager::GetSingleton();
    audioManager->Initialize();
    
    auto defaultDevice = audioManager->GetDefaultInputDevice();
    if (!defaultDevice.deviceId.empty()) {
        selectedInputDeviceId = defaultDevice.deviceId;
        selectedInputDeviceName = defaultDevice.deviceName;
        useDefaultInputDevice = true;
        
        SaveSettings();
        
        std::stringstream msg;
        msg << "SettingsManager: Set default audio device: " << defaultDevice.deviceName << " (ID: " << defaultDevice.deviceId << ")";
        WriteDebugFile(msg.str());
    } else {
        WriteDebugFile("SettingsManager: WARNING - No default audio device found");
    }
}

