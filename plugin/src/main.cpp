#include "RE/Skyrim.h"
#include "SKSE/SKSE.h"
#include "DialogueListener.h"
#include "VoiceModeManager.h"
#include "SettingsManager.h"
#include "AudioDeviceManager.h"
#include "SettingsMenu.h"
#include "SidecarClient.h"
#include "GameCommandExecutor.h"
#include "VanillaAiInterceptor.h"
#include "NpcWatchManager.h"
#include "WorldEventListener.h"
#include "PerceptionPoller.h"
#include "RE/C/Calendar.h"
#include "RE/S/ScriptEventSourceHolder.h"
#include <fstream>
#include <filesystem>
#include <functional>
#include <memory>
#include <thread>
#include <chrono>
#include <Windows.h>
#include <sstream>
#include <iomanip>
#include <exception>
#include <csignal>

using namespace SKSE;
using namespace RE;
using namespace std::literals;

namespace {
    void WriteRawCrashFile(const char* text, DWORD len) {
        HANDLE h = CreateFileA(
            "C:\\Users\\madwh\\Desktop\\skyrim-ai-voice-mod\\data\\logs\\skyrim_crash_veh.txt",
            GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h != INVALID_HANDLE_VALUE) {
            DWORD written = 0;
            WriteFile(h, text, len, &written, nullptr);
            FlushFileBuffers(h);
            CloseHandle(h);
        }
    }

    LONG WINAPI CrashVehHandler(EXCEPTION_POINTERS* ep) {
        if (!ep || !ep->ExceptionRecord || !ep->ContextRecord) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        const DWORD code = ep->ExceptionRecord->ExceptionCode;
        // Ignore C++ EH (0xE06D7363), thread naming (0x406D1388), and non-fatal codes (< 0xC0000000).
        if (code < 0xC0000000 || code == 0xE06D7363) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        static std::atomic<bool> logged{ false };
        if (logged.exchange(true)) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        char buf[4096];
        auto* er = ep->ExceptionRecord;
        auto* ctx = ep->ContextRecord;
        HMODULE mod = nullptr;
        char modName[MAX_PATH] = "<unknown>";
        uintptr_t rva = 0;
        if (GetModuleHandleExA(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                reinterpret_cast<LPCSTR>(ctx->Rip), &mod) && mod) {
            GetModuleFileNameA(mod, modName, MAX_PATH);
            rva = static_cast<uintptr_t>(ctx->Rip) - reinterpret_cast<uintptr_t>(mod);
        }
        int off = std::snprintf(
            buf, sizeof(buf),
            "VEH ExceptionCode=0x%08lX Addr=0x%llX RIP=0x%llX Module=%s+0x%llX\r\n"
            "RCX=0x%llX RDX=0x%llX R8=0x%llX R9=0x%llX RAX=0x%llX RBX=0x%llX RSP=0x%llX\r\n",
            code,
            static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(er->ExceptionAddress)),
            static_cast<unsigned long long>(ctx->Rip),
            modName,
            static_cast<unsigned long long>(rva),
            static_cast<unsigned long long>(ctx->Rcx),
            static_cast<unsigned long long>(ctx->Rdx),
            static_cast<unsigned long long>(ctx->R8),
            static_cast<unsigned long long>(ctx->R9),
            static_cast<unsigned long long>(ctx->Rax),
            static_cast<unsigned long long>(ctx->Rbx),
            static_cast<unsigned long long>(ctx->Rsp));
        if (off > 0 && static_cast<size_t>(off) < sizeof(buf)) {
            void* frames[20]{};
            USHORT n = RtlCaptureStackBackTrace(0, 20, frames, nullptr);
            off += std::snprintf(buf + off, sizeof(buf) - off, "Backtrace (%u frames):\r\n", static_cast<unsigned>(n));
            for (USHORT i = 0; i < n && off > 0 && static_cast<size_t>(off) < sizeof(buf) - 128; ++i) {
                HMODULE fm = nullptr;
                char fn[MAX_PATH] = "<unknown>";
                uintptr_t frva = 0;
                if (GetModuleHandleExA(
                        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                        reinterpret_cast<LPCSTR>(frames[i]), &fm) && fm) {
                    GetModuleFileNameA(fm, fn, MAX_PATH);
                    const char* base = std::strrchr(fn, '\\');
                    frva = reinterpret_cast<uintptr_t>(frames[i]) - reinterpret_cast<uintptr_t>(fm);
                    off += std::snprintf(buf + off, sizeof(buf) - off, "  [%u] %s+0x%llX\r\n",
                        static_cast<unsigned>(i), base ? base + 1 : fn, static_cast<unsigned long long>(frva));
                } else {
                    off += std::snprintf(buf + off, sizeof(buf) - off, "  [%u] 0x%llX\r\n",
                        static_cast<unsigned>(i), static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(frames[i])));
                }
            }
        }
        if (off > 0) {
            WriteRawCrashFile(buf, static_cast<DWORD>(off));
        }
        return EXCEPTION_CONTINUE_SEARCH;
    }

    void LogFatalBacktrace(const char* reason) {
        try {
            auto path = std::filesystem::path(std::getenv("USERPROFILE"));
            path /= "Documents";
            path /= "My Games";
            path /= "Skyrim Special Edition";
            path /= "SKSE";
            std::filesystem::create_directories(path);
            path /= "SkyrimAIVoiceMod_crash.txt";
            std::ofstream f(path, std::ios::trunc);
            if (f.is_open()) {
                f << "FATAL: " << (reason ? reason : "unknown") << "\n";
                if (auto ep = std::current_exception()) {
                    try {
                        std::rethrow_exception(ep);
                    } catch (const std::exception& ex) {
                        f << "std::exception::what() = " << ex.what() << "\n";
                    } catch (...) {
                        f << "non-std::exception active\n";
                    }
                }
                void* frames[20]{};
                USHORT n = RtlCaptureStackBackTrace(0, 20, frames, nullptr);
                f << "Backtrace (" << std::dec << n << " frames):\n";
                for (USHORT i = 0; i < n; ++i) {
                    HMODULE fm = nullptr;
                    char fn[MAX_PATH] = "<unknown>";
                    uintptr_t frva = 0;
                    if (GetModuleHandleExA(
                            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            reinterpret_cast<LPCSTR>(frames[i]), &fm) && fm) {
                        GetModuleFileNameA(fm, fn, MAX_PATH);
                        const char* base = std::strrchr(fn, '\\');
                        frva = reinterpret_cast<uintptr_t>(frames[i]) - reinterpret_cast<uintptr_t>(fm);
                        f << "  [" << std::dec << i << "] " << (base ? base + 1 : fn) << "+0x" << std::hex << frva << "\n";
                    } else {
                        f << "  [" << std::dec << i << "] 0x" << std::hex << reinterpret_cast<uintptr_t>(frames[i]) << "\n";
                    }
                }
                f.flush();
            }
        } catch (...) {}
    }

    void CrashTerminateHandler() {
        LogFatalBacktrace("std::terminate");
        std::_Exit(1);
    }

    void CrashSigAbrtHandler(int) {
        LogFatalBacktrace("SIGABRT");
        std::_Exit(1);
    }

    LONG WINAPI CrashUnhandledFilter(EXCEPTION_POINTERS* ep) {
        if (ep && ep->ExceptionRecord) {
            std::ostringstream oss;
            oss << "UnhandledException code=0x" << std::hex << ep->ExceptionRecord->ExceptionCode;
            LogFatalBacktrace(oss.str().c_str());
        } else {
            LogFatalBacktrace("UnhandledException (null ep)");
        }
        return EXCEPTION_EXECUTE_HANDLER;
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
    constexpr std::uint32_t kSerializationUniqueID = 'SAIV';
    constexpr std::uint32_t kCommitRecordType = 'CMIT';
    constexpr std::uint32_t kCommitRecordVersion = 1;

    void OnSaveGame(SKSE::SerializationInterface* a_intfc) {
        double gameHours = 0.0;
        if (auto* cal = RE::Calendar::GetSingleton()) {
            gameHours = static_cast<double>(cal->GetHoursPassed());
        }
        std::string commitId = SidecarClient::GetSingleton()->RequestSaveCommit("SkyrimSave", gameHours, 800);
        if (!commitId.empty()) {
            a_intfc->WriteRecord(kCommitRecordType, kCommitRecordVersion, commitId.data(), static_cast<std::uint32_t>(commitId.size()));
            WriteDebugFile("OnSaveGame: persisted commit_id=" + commitId + " into .skse co-save");
        } else {
            WriteDebugFile("OnSaveGame: no active commit_id (sidecar offline or uninitialized)");
        }
    }

    std::string GetPlayerCharacterName() {
        if (auto* player = RE::PlayerCharacter::GetSingleton()) {
            const char* name = player->GetName();
            if (name && name[0] != '\0') {
                return std::string(name);
            }
        }
        return "";
    }

    void OnLoadGame(SKSE::SerializationInterface* a_intfc) {
        std::uint32_t type = 0, version = 0, length = 0;
        while (a_intfc->GetNextRecordInfo(type, version, length)) {
            if (type == kCommitRecordType && version == kCommitRecordVersion && length > 0 && length <= 128) {
                std::string commitId(length, '\0');
                if (a_intfc->ReadRecordData(commitId.data(), length) == length) {
                    const std::string playerName = GetPlayerCharacterName();
                    WriteDebugFile("OnLoadGame: restored commit_id=" + commitId + " player_name=" + playerName + " from .skse co-save");
                    SidecarClient::GetSingleton()->SendSessionLoad(commitId, "SkyrimSave", playerName);
                }
            }
        }
    }

    void OnRevertGame(SKSE::SerializationInterface*) {
        VanillaAiInterceptor::GetSingleton()->ReleaseAllLeases(false);
        NpcWatchManager::GetSingleton()->ClearAll();
        SidecarClient::GetSingleton()->SetActiveCommitId("");
        WriteDebugFile("OnRevertGame: cleared active commit_id, AI leases, and NPC watches");
    }

    LPTOP_LEVEL_EXCEPTION_FILTER g_prevExceptionFilter = nullptr;
    LONG WINAPI CrashDiagFilter(EXCEPTION_POINTERS* ep) {
        if (ep && ep->ExceptionRecord) {
            std::ostringstream oss;
            oss << "CRASH_DIAG: code=0x" << std::hex << std::uppercase
                << ep->ExceptionRecord->ExceptionCode
                << " addr=0x" << reinterpret_cast<std::uintptr_t>(ep->ExceptionRecord->ExceptionAddress);
            HMODULE mod = nullptr;
            if (GetModuleHandleExA(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    reinterpret_cast<LPCSTR>(ep->ExceptionRecord->ExceptionAddress),
                    &mod) && mod) {
                char modPath[MAX_PATH]{};
                GetModuleFileNameA(mod, modPath, MAX_PATH);
                const auto rva = reinterpret_cast<std::uintptr_t>(ep->ExceptionRecord->ExceptionAddress)
                    - reinterpret_cast<std::uintptr_t>(mod);
                oss << " mod=" << modPath << " +0x" << rva;
            }
            WriteDebugFile(oss.str());
        }
        return g_prevExceptionFilter ? g_prevExceptionFilter(ep) : EXCEPTION_CONTINUE_SEARCH;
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
    g_prevExceptionFilter = SetUnhandledExceptionFilter(CrashDiagFilter);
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
    
    // Регистрируемся на события активации NPC и полные мировые события (M2-5)
    auto* scriptEventSource = RE::ScriptEventSourceHolder::GetSingleton();
    if (scriptEventSource) {
        scriptEventSource->GetEventSource<RE::TESActivateEvent>()->AddEventSink(DialogueListener::GetSingleton());
        WriteDebugFile("DialogueListener registered for TESActivateEvent");
        WorldEventListener::GetSingleton()->RegisterAll();
        WriteDebugFile("WorldEventListener registered (Hit, Death, Combat, Quest, Container, CellLoaded)");
    } else {
        WriteDebugFile("WARNING: Failed to get ScriptEventSourceHolder");
    }
    
    // Инициализируем AudioDeviceManager (для получения списка аудиоустройств + DualSense Mic PTT)
    auto* audioDeviceManager = AudioDeviceManager::GetSingleton();
    audioDeviceManager->Initialize();
    audioDeviceManager->StartDualSenseMicMonitor();
    DialogueListener::GetSingleton()->StartMicHotkeyWatcher();
    WriteDebugFile("AudioDeviceManager + DualSense Mic + Hold-V PTT initialized");
    
    // Инициализируем SettingsManager (загружает настройки, включая выбранное аудиоустройство)
    auto* settingsManager = SettingsManager::GetSingleton();
    settingsManager->LoadSettings();
    WriteDebugFile("SettingsManager initialized and settings loaded");
    
    // Инициализируем VoiceModeManager
    auto* voiceModeManager = VoiceModeManager::GetSingleton();
    voiceModeManager->Initialize();
    WriteDebugFile("VoiceModeManager initialized");

    // Install BookMenu dynamic letter text hook for courier notes (M17)
    GameCommandExecutor::GetSingleton()->InstallHooks();
    WriteDebugFile("GameCommandExecutor hooks installed");

    AddVectoredExceptionHandler(1, CrashVehHandler);
    std::set_terminate(CrashTerminateHandler);
    std::signal(SIGABRT, CrashSigAbrtHandler);
    SetUnhandledExceptionFilter(CrashUnhandledFilter);
    // Install Creation Engine AI Package Interceptor hooks (journal#1050)
    if (VanillaAiInterceptor::GetSingleton()->InstallHooks()) {
        WriteDebugFile("VanillaAiInterceptor hooks installed (EvaluatePackage + ApplyNewPackage + PutCreatedPackage)");
    } else {
        WriteDebugFile("WARN: VanillaAiInterceptor hooks failed to install");
    }

    // Запускаем фоновый WebSocket клиент к Rust sidecar (ws://127.0.0.1:17420/ws/game)
    SidecarClient::GetSingleton()->Start(L"127.0.0.1", 17420, L"/ws/game");

    // Регистрируем сериализацию в .skse co-save для хранения commit_id графа знаний (journal#3)
    if (auto* serialization = GetSerializationInterface()) {
        serialization->SetUniqueID(kSerializationUniqueID);
        serialization->SetSaveCallback(OnSaveGame);
        serialization->SetLoadCallback(OnLoadGame);
        serialization->SetRevertCallback(OnRevertGame);
        WriteDebugFile("SKSE SerializationInterface registered (SAIV co-save commit_id)");
    }

    // Регистрируемся на сообщения SKSE (kDataLoaded, kNewGame)
    auto* messaging = GetMessagingInterface();
    if (messaging) {
        messaging->RegisterListener([](MessagingInterface::Message* a_msg) {
            if (a_msg->type == MessagingInterface::kDataLoaded) {
                WriteDebugFile("kDataLoaded: Game data loaded, showing welcome message");
                NpcWatchManager::GetSingleton()->Install();
                auto* settingsMenu = SettingsMenu::GetSingleton();
                settingsMenu->ShowWelcomeMessage();
                PerceptionPoller::GetSingleton()->Start(1500);
                WriteDebugFile("Welcome message shown + PerceptionPoller started (1500ms)");
            } else if (a_msg->type == MessagingInterface::kNewGame) {
                WriteDebugFile("kNewGame: notifying Rust sidecar");
                SidecarClient::GetSingleton()->SendNewGame();
            } else if (a_msg->type == MessagingInterface::kPreLoadGame) {
                WriteDebugFile("kPreLoadGame: clearing active commit_id before save load");
                SidecarClient::GetSingleton()->SetActiveCommitId("");
            } else if (a_msg->type == MessagingInterface::kPostLoadGame) {
                const bool loadSuccess = a_msg->data != nullptr;
                if (loadSuccess) {
                    const std::string restoredCommit = SidecarClient::GetSingleton()->GetActiveCommitId();
                    if (restoredCommit.empty()) {
                        const std::string playerName = GetPlayerCharacterName();
                        WriteDebugFile("kPostLoadGame: vanilla/co-save-less save loaded -> sending SessionLoad (player_name=" + playerName + ")");
                        SidecarClient::GetSingleton()->SendSessionLoad("", "SkyrimSave", playerName);
                    } else {
                        WriteDebugFile("kPostLoadGame: co-save commit_id already restored (" + restoredCommit + ")");
                    }
                }
            }
        });
        WriteDebugFile("Registered for kDataLoaded and kNewGame messages");
    } else {
        WriteDebugFile("WARNING: Failed to get MessagingInterface");
    }
    
    WriteDebugFile("SKSEPlugin_Load completed successfully");
    return true;
}

