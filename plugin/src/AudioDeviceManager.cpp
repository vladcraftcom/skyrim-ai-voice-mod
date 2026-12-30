#ifdef _WIN32
// Для Windows используем Windows API
// ВАЖНО: Windows API заголовки должны быть ПЕРЕД SKSE/Logger.h
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX  // Предотвращаем конфликты с min/max макросами
#include <windows.h>
#include <mmsystem.h>
#include <winhttp.h>
#include <objidl.h>
#include <algorithm>
namespace Gdiplus {
    using std::min;
    using std::max;
}
#include <gdiplus.h>
#include <mmdeviceapi.h>
#include <comdef.h>
#include <Functiondiscoverykeys_devpkey.h>
#include <propsys.h>
#include <audioclient.h>

#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "oleaut32.lib")
#pragma comment(lib, "propsys.lib")
#pragma comment(lib, "winmm.lib")
#pragma comment(lib, "winhttp.lib")
#pragma comment(lib, "gdiplus.lib")
#endif

#include "AudioDeviceManager.h"
// НЕ включаем SKSE/Logger.h здесь, так как Windows API конфликтует с spdlog
// Используем только WriteDebugFile для логирования
#include <atomic>
#include <cstring>
#include <fstream>
#include <filesystem>
#include <mutex>
#include <sstream>
#include <thread>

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

// ============================================================================
// M38-2 (journal#700, #703): Real PC Push-to-Talk WinMM 16kHz Mono WAV Capture,
// WinHTTP Uploader -> Sidecar /api/dialogue/voice_audio, & DualSense Mic Button
// ============================================================================
#ifdef _WIN32
namespace {
    constexpr DWORD kPttSampleRate = 16000;
    constexpr WORD kPttBitsPerSample = 16;
    constexpr WORD kPttChannels = 1;
    constexpr size_t kPttNumBuffers = 4;
    constexpr size_t kPttBufferBytes = 3200; // 100ms @ 16kHz 16-bit mono
    constexpr size_t kPttMaxPcmBytes = kPttSampleRate * 2 * 45; // cap at 45s

    std::mutex g_pttMutex;
    std::atomic<bool> g_pttRecording{ false };
    HWAVEIN g_waveIn = nullptr;
    WAVEHDR g_waveHeaders[kPttNumBuffers]{};
    std::vector<uint8_t> g_waveBufs[kPttNumBuffers];
    std::vector<uint8_t> g_pcmAccum;

    std::atomic<bool> g_dualSenseMonitorStarted{ false };
    std::atomic<bool> g_dualSenseMicHeld{ false };

    void CALLBACK PttWaveInProc(
        HWAVEIN hwi,
        UINT uMsg,
        DWORD_PTR /*dwInstance*/,
        DWORD_PTR dwParam1,
        DWORD_PTR /*dwParam2*/
    ) {
        if (uMsg != WIM_DATA) return;
        auto* hdr = reinterpret_cast<WAVEHDR*>(dwParam1);
        if (!hdr) return;
        if (hdr->dwBytesRecorded > 0 && g_pttRecording.load()) {
            std::lock_guard<std::mutex> lock(g_pttMutex);
            if (g_pcmAccum.size() + hdr->dwBytesRecorded <= kPttMaxPcmBytes) {
                const auto* src = reinterpret_cast<const uint8_t*>(hdr->lpData);
                g_pcmAccum.insert(g_pcmAccum.end(), src, src + hdr->dwBytesRecorded);
            }
        }
        if (g_pttRecording.load() && hwi) {
            hdr->dwBytesRecorded = 0;
            waveInAddBuffer(hwi, hdr, sizeof(WAVEHDR));
        }
    }

    std::vector<uint8_t> WrapPcmInWav(const std::vector<uint8_t>& pcm) {
        std::vector<uint8_t> wav;
        const uint32_t dataSize = static_cast<uint32_t>(pcm.size());
        const uint32_t riffSize = 36 + dataSize;
        const uint32_t byteRate = kPttSampleRate * kPttChannels * (kPttBitsPerSample / 8);
        const uint16_t blockAlign = kPttChannels * (kPttBitsPerSample / 8);

        wav.resize(44 + pcm.size());
        auto writeU32 = [&](size_t off, uint32_t v) { std::memcpy(wav.data() + off, &v, 4); };
        auto writeU16 = [&](size_t off, uint16_t v) { std::memcpy(wav.data() + off, &v, 2); };

        std::memcpy(wav.data() + 0, "RIFF", 4);
        writeU32(4, riffSize);
        std::memcpy(wav.data() + 8, "WAVE", 4);
        std::memcpy(wav.data() + 12, "fmt ", 4);
        writeU32(16, 16); // PCM chunk size
        writeU16(20, 1);  // PCM format
        writeU16(22, kPttChannels);
        writeU32(24, kPttSampleRate);
        writeU32(28, byteRate);
        writeU16(32, blockAlign);
        writeU16(34, kPttBitsPerSample);
        std::memcpy(wav.data() + 36, "data", 4);
        writeU32(40, dataSize);
        if (!pcm.empty()) {
            std::memcpy(wav.data() + 44, pcm.data(), pcm.size());
        }
        return wav;
    }

    LRESULT CALLBACK DualSenseRawInputWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        if (msg == WM_INPUT) {
            UINT size = 0;
            if (GetRawInputData(reinterpret_cast<HRAWINPUT>(lParam), RID_INPUT, nullptr, &size, sizeof(RAWINPUTHEADER)) == 0 && size > 0 && size <= 1024) {
                std::vector<uint8_t> buf(size);
                if (GetRawInputData(reinterpret_cast<HRAWINPUT>(lParam), RID_INPUT, buf.data(), &size, sizeof(RAWINPUTHEADER)) == size) {
                    const auto* raw = reinterpret_cast<const RAWINPUT*>(buf.data());
                    if (raw->header.dwType == RIM_TYPEHID) {
                        RID_DEVICE_INFO devInfo{};
                        devInfo.cbSize = sizeof(RID_DEVICE_INFO);
                        UINT infoSize = sizeof(RID_DEVICE_INFO);
                        if (GetRawInputDeviceInfoA(raw->header.hDevice, RIDI_DEVICEINFO, &devInfo, &infoSize) != static_cast<UINT>(-1)) {
                            const bool isSonyDualSense =
                                devInfo.dwType == RIM_TYPEHID &&
                                devInfo.hid.dwVendorId == 0x054C &&
                                (devInfo.hid.dwProductId == 0x0CE6 || devInfo.hid.dwProductId == 0x0DF2);
                            if (isSonyDualSense && raw->data.hid.dwCount > 0 && raw->data.hid.dwSizeHid >= 11) {
                                const uint8_t* report = raw->data.hid.bRawData;
                                const uint8_t reportId = report[0];
                                bool micBit = false;
                                if (reportId == 0x01 && raw->data.hid.dwSizeHid >= 11) {
                                    // DualSense USB report 0x01: byte 10 bit 0x04 = Mute/Mic button
                                    micBit = (report[10] & 0x04) != 0;
                                } else if (reportId == 0x31 && raw->data.hid.dwSizeHid >= 12) {
                                    // DualSense Bluetooth report 0x31: byte 11 bit 0x04 = Mute/Mic button
                                    micBit = (report[11] & 0x04) != 0;
                                }
                                g_dualSenseMicHeld.store(micBit);
                            }
                        }
                    }
                }
            }
            return 0;
        }
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }
}

bool AudioDeviceManager::StartPttCapture() {
    if (g_pttRecording.load()) {
        return true;
    }
    std::lock_guard<std::mutex> lock(g_pttMutex);
    g_pcmAccum.clear();
    g_pcmAccum.reserve(kPttSampleRate * 2 * 5);

    WAVEFORMATEX wf{};
    wf.wFormatTag = WAVE_FORMAT_PCM;
    wf.nChannels = kPttChannels;
    wf.nSamplesPerSec = kPttSampleRate;
    wf.wBitsPerSample = kPttBitsPerSample;
    wf.nBlockAlign = (wf.nChannels * wf.wBitsPerSample) / 8;
    wf.nAvgBytesPerSec = wf.nSamplesPerSec * wf.nBlockAlign;
    wf.cbSize = 0;

    MMRESULT res = waveInOpen(
        &g_waveIn,
        WAVE_MAPPER,
        &wf,
        reinterpret_cast<DWORD_PTR>(&PttWaveInProc),
        0,
        CALLBACK_FUNCTION
    );
    if (res != MMSYSERR_NOERROR || !g_waveIn) {
        WriteDebugFile("AudioDeviceManager: waveInOpen failed with code " + std::to_string(res));
        g_waveIn = nullptr;
        return false;
    }

    g_pttRecording.store(true);
    for (size_t i = 0; i < kPttNumBuffers; ++i) {
        g_waveBufs[i].assign(kPttBufferBytes, 0);
        std::memset(&g_waveHeaders[i], 0, sizeof(WAVEHDR));
        g_waveHeaders[i].lpData = reinterpret_cast<LPSTR>(g_waveBufs[i].data());
        g_waveHeaders[i].dwBufferLength = static_cast<DWORD>(kPttBufferBytes);
        waveInPrepareHeader(g_waveIn, &g_waveHeaders[i], sizeof(WAVEHDR));
        waveInAddBuffer(g_waveIn, &g_waveHeaders[i], sizeof(WAVEHDR));
    }

    res = waveInStart(g_waveIn);
    if (res != MMSYSERR_NOERROR) {
        WriteDebugFile("AudioDeviceManager: waveInStart failed with code " + std::to_string(res));
        g_pttRecording.store(false);
        waveInClose(g_waveIn);
        g_waveIn = nullptr;
        return false;
    }

    WriteDebugFile("AudioDeviceManager: PTT WinMM 16kHz mono capture STARTED");
    return true;
}

std::vector<uint8_t> AudioDeviceManager::StopPttCaptureAndBuildWav() {
    g_pttRecording.store(false);
    HWAVEIN localWaveIn = nullptr;
    {
        std::lock_guard<std::mutex> lock(g_pttMutex);
        localWaveIn = g_waveIn;
        g_waveIn = nullptr;
    }
    if (localWaveIn) {
        waveInStop(localWaveIn);
        waveInReset(localWaveIn);
        for (size_t i = 0; i < kPttNumBuffers; ++i) {
            if (g_waveHeaders[i].dwFlags & WHDR_PREPARED) {
                waveInUnprepareHeader(localWaveIn, &g_waveHeaders[i], sizeof(WAVEHDR));
            }
        }
        waveInClose(localWaveIn);
    }

    std::vector<uint8_t> pcmCopy;
    {
        std::lock_guard<std::mutex> lock(g_pttMutex);
        pcmCopy.swap(g_pcmAccum);
    }

    auto wav = WrapPcmInWav(pcmCopy);
    WriteDebugFile("AudioDeviceManager: PTT capture STOPPED, pcm=" + std::to_string(pcmCopy.size()) +
                   " bytes, wav=" + std::to_string(wav.size()) + " bytes");
    return wav;
}

bool AudioDeviceManager::IsPttRecording() const {
    return g_pttRecording.load();
}

bool AudioDeviceManager::PostPttWavToSidecar(
    const std::vector<uint8_t>& wavBytes,
    std::string* outResponse,
    const std::string& artifactId) {
    if (wavBytes.size() <= 44) return false;
    HINTERNET hSession = WinHttpOpen(L"SkyrimAIVoiceMod-PTT/1.0", WINHTTP_ACCESS_TYPE_NO_PROXY, nullptr, nullptr, 0);
    if (!hSession) return false;
    // 90s receive timeout: PTT upload waits for STT + LLM + GPU OmniVoice synthesis even during
    // long utterances or concurrent banter synthesis (fixes WinHTTP err=12002 false-timeout HUD error).
    WinHttpSetTimeouts(hSession, 3000, 5000, 30000, 90000);

    HINTERNET hConnect = WinHttpConnect(hSession, L"127.0.0.1", 17421, 0);
    if (!hConnect) {
        WinHttpCloseHandle(hSession);
        return false;
    }

    std::wstring endpoint = L"/api/dialogue/voice_audio";
    if (!artifactId.empty()) {
        std::wstring wideId(artifactId.begin(), artifactId.end());
        endpoint += L"?artifact_id=" + wideId;
    }

    HINTERNET hRequest = WinHttpOpenRequest(
        hConnect, L"POST", endpoint.c_str(), nullptr,
        WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, 0
    );
    if (!hRequest) {
        WinHttpCloseHandle(hConnect);
        WinHttpCloseHandle(hSession);
        return false;
    }

    const wchar_t* headers = L"Content-Type: audio/wav\r\n";
    BOOL sent = WinHttpSendRequest(
        hRequest,
        headers,
        static_cast<DWORD>(-1L),
        const_cast<uint8_t*>(wavBytes.data()),
        static_cast<DWORD>(wavBytes.size()),
        static_cast<DWORD>(wavBytes.size()),
        0
    );
    bool ok = false;
    if (sent && WinHttpReceiveResponse(hRequest, nullptr)) {
        DWORD statusCode = 0;
        DWORD statusSize = sizeof(statusCode);
        WinHttpQueryHeaders(
            hRequest,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            WINHTTP_HEADER_NAME_BY_INDEX,
            &statusCode,
            &statusSize,
            WINHTTP_NO_HEADER_INDEX
        );
        std::string respBody;
        DWORD avail = 0;
        while (WinHttpQueryDataAvailable(hRequest, &avail) && avail > 0) {
            std::string chunk(avail, '\0');
            DWORD read = 0;
            if (WinHttpReadData(hRequest, chunk.data(), avail, &read) && read > 0) {
                respBody.append(chunk.data(), read);
            } else {
                break;
            }
        }
        if (outResponse) *outResponse = respBody;
        ok = (statusCode >= 200 && statusCode < 300);
        WriteDebugFile("AudioDeviceManager: POST /api/dialogue/voice_audio HTTP " +
                       std::to_string(statusCode) + " body=" + respBody.substr(0, 180));
    } else {
        WriteDebugFile("AudioDeviceManager: POST /api/dialogue/voice_audio failed, err=" +
                       std::to_string(GetLastError()));
    }

    WinHttpCloseHandle(hRequest);
    WinHttpCloseHandle(hConnect);
    WinHttpCloseHandle(hSession);
    return ok;
}

void AudioDeviceManager::StartDualSenseMicMonitor() {
    if (g_dualSenseMonitorStarted.exchange(true)) return;
    std::thread([]() {
        const wchar_t* clsName = L"SkyrimAIDualSenseRawInputWnd";
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(WNDCLASSEXW);
        wc.lpfnWndProc = DualSenseRawInputWndProc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = clsName;
        RegisterClassExW(&wc);

        HWND hwnd = CreateWindowExW(0, clsName, L"", 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, wc.hInstance, nullptr);
        if (!hwnd) {
            WriteDebugFile("AudioDeviceManager: Failed to create DualSense RawInput message window");
            return;
        }
        RAWINPUTDEVICE rid{};
        rid.usUsagePage = 0x01; // Generic Desktop Controls
        rid.usUsage = 0x05;     // Game Pad
        rid.dwFlags = RIDEV_INPUTSINK;
        rid.hwndTarget = hwnd;
        if (RegisterRawInputDevices(&rid, 1, sizeof(RAWINPUTDEVICE))) {
            WriteDebugFile("AudioDeviceManager: DualSense RawInput Mic/Mute button monitor active (VID 0x054C PID 0x0CE6)");
        } else {
            WriteDebugFile("AudioDeviceManager: RegisterRawInputDevices failed, err=" + std::to_string(GetLastError()));
        }

        MSG msg{};
        while (GetMessageW(&msg, hwnd, 0, 0) > 0) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }).detach();
}

bool AudioDeviceManager::IsDualSenseMicHeld() const {
    return g_dualSenseMicHeld.load();
}

void AudioDeviceManager::PlayPttCue(bool /*starting*/) {
    // Intentionally silent: user requested removing click/beep audio cues in favor of
    // the translucent crosshair microphone HUD overlay (journal#714).
}

namespace {
    std::atomic<bool> g_micOverlayThreadStarted{ false };
    std::atomic<bool> g_micOverlayTargetVisible{ false };

    std::wstring GetMicIconPngPath() {
        HMODULE hMod = nullptr;
        if (GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                reinterpret_cast<LPCWSTR>(&GetMicIconPngPath),
                &hMod) && hMod) {
            wchar_t dllPath[MAX_PATH]{};
            DWORD len = GetModuleFileNameW(hMod, dllPath, MAX_PATH);
            if (len > 0 && len < MAX_PATH) {
                std::filesystem::path p(dllPath);
                p.replace_filename(L"SkyrimAIVoiceMod_mic.png");
                return p.wstring();
            }
        }
        return L"Data\\SKSE\\Plugins\\SkyrimAIVoiceMod_mic.png";
    }

    LRESULT CALLBACK MicOverlayWndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam) {
        if (msg == WM_NCHITTEST) return HTTRANSPARENT;
        if (msg == WM_MOUSEACTIVATE) return MA_NOACTIVATE;
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }

    void RenderMicOverlayFrame(HWND hwnd, Gdiplus::Image* pngIcon, int size, BYTE alpha) {
        if (!hwnd || size <= 0) return;

        // Position centered horizontally, directly beneath the center crosshair of Skyrim SE
        HWND gameHwnd = FindWindowW(L"Skyrim Special Edition", nullptr);
        if (!gameHwnd || !IsWindowVisible(gameHwnd)) {
            gameHwnd = GetForegroundWindow();
        }
        RECT rc{ 0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN) };
        if (gameHwnd && GetClientRect(gameHwnd, &rc) && (rc.right - rc.left) > 200) {
            POINT tl{ rc.left, rc.top };
            POINT br{ rc.right, rc.bottom };
            ClientToScreen(gameHwnd, &tl);
            ClientToScreen(gameHwnd, &br);
            rc = { tl.x, tl.y, br.x, br.y };
        }
        const int winW = rc.right - rc.left;
        const int winH = rc.bottom - rc.top;
        const int iconSize = std::clamp(static_cast<int>(winH * 0.024f), 34, 64);
        const int posX = rc.left + (winW - iconSize) / 2;
        const int posY = rc.top + (winH / 2) + std::clamp(static_cast<int>(winH * 0.032f), 28, 78);

        HDC screenDC = GetDC(nullptr);
        HDC memDC = CreateCompatibleDC(screenDC);
        BITMAPINFO bmi{};
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biWidth = iconSize;
        bmi.bmiHeader.biHeight = -iconSize; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        void* bits = nullptr;
        HBITMAP hBmp = CreateDIBSection(screenDC, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0);
        if (hBmp && bits) {
            std::memset(bits, 0, static_cast<size_t>(iconSize) * iconSize * 4);
            HGDIOBJ oldBmp = SelectObject(memDC, hBmp);
            {
                Gdiplus::Graphics g(memDC);
                g.SetSmoothingMode(Gdiplus::SmoothingModeAntiAlias);
                g.SetInterpolationMode(Gdiplus::InterpolationModeHighQualityBicubic);
                g.SetPixelOffsetMode(Gdiplus::PixelOffsetModeHighQuality);
                g.Clear(Gdiplus::Color(0, 0, 0, 0));

                if (pngIcon && pngIcon->GetLastStatus() == Gdiplus::Ok) {
                    g.DrawImage(pngIcon, 0, 0, iconSize, iconSize);
                } else {
                    // Fallback vector mic in Skyrim crosshair ivory-white (#EAEAEA)
                    const Gdiplus::Color col(255, 234, 234, 234);
                    Gdiplus::SolidBrush brush(col);
                    Gdiplus::Pen pen(col, std::max(2.0f, iconSize * 0.06f));
                    pen.SetStartCap(Gdiplus::LineCapRound);
                    pen.SetEndCap(Gdiplus::LineCapRound);
                    const float s = static_cast<float>(iconSize) / 128.0f;
                    Gdiplus::GraphicsPath path;
                    path.AddArc(46 * s, 16 * s, 36 * s, 36 * s, 180.0f, 180.0f);
                    path.AddLine(82 * s, 34 * s, 82 * s, 56 * s);
                    path.AddArc(46 * s, 38 * s, 36 * s, 36 * s, 0.0f, 180.0f);
                    path.CloseFigure();
                    g.FillPath(&brush, &path);
                    g.DrawArc(&pen, 32 * s, 32 * s, 64 * s, 56 * s, 0.0f, 180.0f);
                    g.DrawLine(&pen, 64 * s, 88 * s, 64 * s, 108 * s);
                    g.DrawLine(&pen, 46 * s, 108 * s, 82 * s, 108 * s);
                }
            }

            POINT ptDst{ posX, posY };
            SIZE szDst{ iconSize, iconSize };
            POINT ptSrc{ 0, 0 };
            BLENDFUNCTION bf{};
            bf.BlendOp = AC_SRC_OVER;
            bf.BlendFlags = 0;
            bf.SourceConstantAlpha = alpha; // ~50% translucency when alpha == 128
            bf.AlphaFormat = AC_SRC_ALPHA;

            SetWindowPos(hwnd, HWND_TOPMOST, posX, posY, iconSize, iconSize,
                         SWP_NOACTIVATE | SWP_SHOWWINDOW);
            UpdateLayeredWindow(hwnd, screenDC, &ptDst, &szDst, memDC, &ptSrc, 0, &bf, ULW_ALPHA);

            SelectObject(memDC, oldBmp);
            DeleteObject(hBmp);
        }
        DeleteDC(memDC);
        ReleaseDC(nullptr, screenDC);
    }
}

void AudioDeviceManager::SetMicHudOverlayVisible(bool visible) {
    g_micOverlayTargetVisible.store(visible);
    if (g_micOverlayThreadStarted.exchange(true)) {
        return;
    }

    std::thread([]() {
        Gdiplus::GdiplusStartupInput gdipInput{};
        ULONG_PTR gdipToken = 0;
        Gdiplus::GdiplusStartup(&gdipToken, &gdipInput, nullptr);

        const std::wstring pngPath = GetMicIconPngPath();
        std::unique_ptr<Gdiplus::Image> pngIcon(Gdiplus::Image::FromFile(pngPath.c_str()));
        if (!pngIcon || pngIcon->GetLastStatus() != Gdiplus::Ok) {
            pngIcon.reset();
            WriteDebugFile("AudioDeviceManager: Mic PNG not found, using crisp vector fallback");
        } else {
            WriteDebugFile("AudioDeviceManager: Loaded crosshair mic PNG icon");
        }

        const wchar_t* clsName = L"SkyrimAIMicHudOverlayWnd";
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(WNDCLASSEXW);
        wc.lpfnWndProc = MicOverlayWndProc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = clsName;
        RegisterClassExW(&wc);

        HWND hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            clsName,
            L"",
            WS_POPUP,
            0, 0, 48, 48,
            nullptr, nullptr, wc.hInstance, nullptr
        );
        if (!hwnd) {
            WriteDebugFile("AudioDeviceManager: Failed to create Mic HUD overlay window");
            Gdiplus::GdiplusShutdown(gdipToken);
            return;
        }

        constexpr int kMaxAlpha = 128; // ~50% opacity matching Skyrim crosshair translucency
        int currentAlpha = 0;
        bool isShown = false;

        while (true) {
            MSG msg{};
            while (PeekMessageW(&msg, hwnd, 0, 0, PM_REMOVE)) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            const bool target = g_micOverlayTargetVisible.load();
            const int desiredAlpha = target ? kMaxAlpha : 0;

            if (currentAlpha != desiredAlpha) {
                const int step = 22; // smooth ~100ms fade in/out at 60Hz
                if (currentAlpha < desiredAlpha) {
                    currentAlpha = std::min(desiredAlpha, currentAlpha + step);
                } else {
                    currentAlpha = std::max(desiredAlpha, currentAlpha - step);
                }
                if (currentAlpha > 0) {
                    RenderMicOverlayFrame(hwnd, pngIcon.get(), 48, static_cast<BYTE>(currentAlpha));
                    isShown = true;
                } else if (isShown) {
                    ShowWindow(hwnd, SW_HIDE);
                    isShown = false;
                }
                std::this_thread::sleep_for(std::chrono::milliseconds(16));
            } else {
                std::this_thread::sleep_for(std::chrono::milliseconds(25));
            }
        }
    }).detach();
}
#else
bool AudioDeviceManager::StartPttCapture() { return false; }
std::vector<uint8_t> AudioDeviceManager::StopPttCaptureAndBuildWav() { return {}; }
bool AudioDeviceManager::IsPttRecording() const { return false; }
bool AudioDeviceManager::PostPttWavToSidecar(const std::vector<uint8_t>&, std::string*, const std::string&) { return false; }
void AudioDeviceManager::StartDualSenseMicMonitor() {}
bool AudioDeviceManager::IsDualSenseMicHeld() const { return false; }
void AudioDeviceManager::PlayPttCue(bool) {}
void AudioDeviceManager::SetMicHudOverlayVisible(bool) {}
#endif

