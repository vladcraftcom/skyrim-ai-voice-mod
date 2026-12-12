#ifdef _WIN32
// Для Windows используем Windows API
// ВАЖНО: Windows API заголовки должны быть ПЕРЕД SKSE/Logger.h
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX  // Предотвращаем конфликты с min/max макросами
#include <windows.h>
#include <mmdeviceapi.h>
#include <comdef.h>
#include <Functiondiscoverykeys_devpkey.h>
#include <propsys.h>
#include <audioclient.h>

#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "oleaut32.lib")
#pragma comment(lib, "propsys.lib")
#endif

#include "AudioDeviceManager.h"
// НЕ включаем SKSE/Logger.h здесь, так как Windows API конфликтует с spdlog
// Используем только WriteDebugFile для логирования
#include <fstream>
#include <filesystem>
#include <sstream>

#ifdef _WIN32
// COM helper для безопасной работы с интерфейсами
template<typename T>
class ComPtr {
public:
    ComPtr() : ptr_(nullptr) {}
    ~ComPtr() { Release(); }
    
    T** operator&() { return &ptr_; }
    T* operator->() { return ptr_; }
    T* Get() { return ptr_; }
    
    void Release() {
        if (ptr_) {
            ptr_->Release();
            ptr_ = nullptr;
        }
    }
    
private:
    T* ptr_;
};
#endif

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

AudioDeviceManager* AudioDeviceManager::GetSingleton() {
    static AudioDeviceManager instance;
    return &instance;
}

void AudioDeviceManager::Initialize() {
    if (initialized) {
        return;
    }
    
    EnumerateInputDevices();
    initialized = true;
    
    std::stringstream msg;
    msg << "AudioDeviceManager: Initialized with " << inputDevices.size() << " input devices";
    WriteDebugFile(msg.str());
}

void AudioDeviceManager::EnumerateInputDevices() {
    inputDevices.clear();
    
#ifdef _WIN32
    // Инициализируем COM
    HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (FAILED(hr) && hr != RPC_E_CHANGED_MODE) {
        WriteDebugFile("AudioDeviceManager: Failed to initialize COM");
        return;
    }
    
    // Получаем интерфейс для работы с устройствами
    ComPtr<IMMDeviceEnumerator> deviceEnumerator;
    hr = CoCreateInstance(
        __uuidof(MMDeviceEnumerator),
        nullptr,
        CLSCTX_ALL,
        __uuidof(IMMDeviceEnumerator),
        (void**)&deviceEnumerator
    );
    
    if (FAILED(hr)) {
        WriteDebugFile("AudioDeviceManager: Failed to create device enumerator");
        CoUninitialize();
        return;
    }
    
    // Получаем устройство по умолчанию
    ComPtr<IMMDevice> defaultDevice;
    hr = deviceEnumerator->GetDefaultAudioEndpoint(eCapture, eConsole, &defaultDevice);
    std::string defaultDeviceId;
    
    if (SUCCEEDED(hr)) {
        LPWSTR defaultId = nullptr;
        if (SUCCEEDED(defaultDevice->GetId(&defaultId))) {
            // Конвертируем из wchar_t в std::string
            int size = WideCharToMultiByte(CP_UTF8, 0, defaultId, -1, nullptr, 0, nullptr, nullptr);
            if (size > 0) {
                std::vector<char> buffer(size);
                WideCharToMultiByte(CP_UTF8, 0, defaultId, -1, buffer.data(), size, nullptr, nullptr);
                defaultDeviceId = buffer.data();
            }
            CoTaskMemFree(defaultId);
        }
    }
    
    // Получаем коллекцию всех устройств захвата
    ComPtr<IMMDeviceCollection> deviceCollection;
    hr = deviceEnumerator->EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE, &deviceCollection);
    
    if (FAILED(hr)) {
        WriteDebugFile("AudioDeviceManager: Failed to enumerate devices");
        CoUninitialize();
        return;
    }
    
    // Получаем количество устройств
    UINT deviceCount = 0;
    hr = deviceCollection->GetCount(&deviceCount);
    
    if (FAILED(hr)) {
        WriteDebugFile("AudioDeviceManager: Failed to get device count");
        CoUninitialize();
        return;
    }
    
    // Итерируемся по всем устройствам
    for (UINT i = 0; i < deviceCount; ++i) {
        ComPtr<IMMDevice> device;
        hr = deviceCollection->Item(i, &device);
        
        if (FAILED(hr)) {
            continue;
        }
        
        // Получаем ID устройства
        LPWSTR deviceId = nullptr;
        hr = device->GetId(&deviceId);
        
        if (FAILED(hr) || !deviceId) {
            continue;
        }
        
        // Конвертируем ID в std::string
        int idSize = WideCharToMultiByte(CP_UTF8, 0, deviceId, -1, nullptr, 0, nullptr, nullptr);
        std::string deviceIdStr;
        if (idSize > 0) {
            std::vector<char> idBuffer(idSize);
            WideCharToMultiByte(CP_UTF8, 0, deviceId, -1, idBuffer.data(), idSize, nullptr, nullptr);
            deviceIdStr = idBuffer.data();
        }
        CoTaskMemFree(deviceId);
        
        // Получаем свойства устройства
        ComPtr<IPropertyStore> properties;
        hr = device->OpenPropertyStore(STGM_READ, &properties);
        
        if (FAILED(hr)) {
            continue;
        }
        
        // Получаем имя устройства
        PROPVARIANT friendlyName;
        PropVariantInit(&friendlyName);
        hr = properties->GetValue(PKEY_Device_FriendlyName, &friendlyName);
        
        std::string deviceName;
        if (SUCCEEDED(hr) && friendlyName.vt == VT_LPWSTR && friendlyName.pwszVal) {
            int nameSize = WideCharToMultiByte(CP_UTF8, 0, friendlyName.pwszVal, -1, nullptr, 0, nullptr, nullptr);
            if (nameSize > 0) {
                std::vector<char> nameBuffer(nameSize);
                WideCharToMultiByte(CP_UTF8, 0, friendlyName.pwszVal, -1, nameBuffer.data(), nameSize, nullptr, nullptr);
                deviceName = nameBuffer.data();
            }
        }
        PropVariantClear(&friendlyName);
        
        // Проверяем, является ли это устройством по умолчанию
        bool isDefault = (deviceIdStr == defaultDeviceId);
        
        // Создаем информацию об устройстве
        AudioDeviceInfo deviceInfo(deviceIdStr, deviceName.empty() ? "Unknown Device" : deviceName, isDefault);
        
        // Получаем информацию о формате (частота дискретизации, каналы)
        ComPtr<IMMEndpoint> endpoint;
        hr = device->QueryInterface(__uuidof(IMMEndpoint), (void**)&endpoint);
        
        if (SUCCEEDED(hr)) {
            ComPtr<IAudioClient> audioClient;
            hr = device->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, (void**)&audioClient);
            
            if (SUCCEEDED(hr)) {
                WAVEFORMATEX* format = nullptr;
                hr = audioClient->GetMixFormat(&format);
                
                if (SUCCEEDED(hr) && format) {
                    deviceInfo.sampleRate = format->nSamplesPerSec;
                    deviceInfo.channels = format->nChannels;
                    CoTaskMemFree(format);
                }
            }
        }
        
        inputDevices.push_back(deviceInfo);
        
        std::stringstream msg;
        msg << "AudioDeviceManager: Found device - " << deviceInfo.deviceName 
            << " (ID: " << deviceInfo.deviceId << ", Default: " << (isDefault ? "Yes" : "No") << ")";
        WriteDebugFile(msg.str());
    }
    
    CoUninitialize();
    
#else
    // Для других платформ (Linux, macOS) можно использовать PortAudio или другую библиотеку
    // Пока что оставляем пустым
    WriteDebugFile("AudioDeviceManager: Platform not supported for device enumeration");
#endif
}

std::vector<AudioDeviceInfo> AudioDeviceManager::GetAvailableInputDevices() {
    if (!initialized) {
        Initialize();
    }
    return inputDevices;
}

AudioDeviceInfo AudioDeviceManager::GetDeviceInfo(const std::string& deviceId) {
    if (!initialized) {
        Initialize();
    }
    
    for (const auto& device : inputDevices) {
        if (device.deviceId == deviceId) {
            return device;
        }
    }
    
    // Если устройство не найдено, возвращаем пустую структуру
    return AudioDeviceInfo();
}

AudioDeviceInfo AudioDeviceManager::GetDefaultInputDevice() {
    if (!initialized) {
        Initialize();
    }
    
    for (const auto& device : inputDevices) {
        if (device.isDefault) {
            return device;
        }
    }
    
    // Если устройство по умолчанию не найдено, возвращаем первое доступное или пустое
    if (!inputDevices.empty()) {
        return inputDevices[0];
    }
    
    return AudioDeviceInfo();
}

bool AudioDeviceManager::IsDeviceAvailable(const std::string& deviceId) {
    if (!initialized) {
        Initialize();
    }
    
    for (const auto& device : inputDevices) {
        if (device.deviceId == deviceId) {
            return true;
        }
    }
    
    return false;
}

void AudioDeviceManager::RefreshDeviceList() {
    initialized = false;
    EnumerateInputDevices();
    initialized = true;
    
    std::stringstream msg;
    msg << "AudioDeviceManager: Refreshed device list, found " << inputDevices.size() << " devices";
    WriteDebugFile(msg.str());
}

