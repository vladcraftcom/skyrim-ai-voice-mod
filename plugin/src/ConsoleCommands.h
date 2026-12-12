#pragma once
#include "RE/Skyrim.h"

class ConsoleCommands {
public:
    static ConsoleCommands* GetSingleton();
    
    // Инициализация команд (регистрация через CommandTable)
    void RegisterCommands();
    
private:
    ConsoleCommands() = default;
    ConsoleCommands(const ConsoleCommands&) = delete;
    ConsoleCommands& operator=(const ConsoleCommands&) = delete;
    
    // Вспомогательные функции для команд
    static void EnableVoiceModeCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
    static void DisableVoiceModeCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
    static void VoiceModeStatusCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
    static void ListAudioDevicesCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
    static void SetAudioDeviceCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
    static void OpenSettingsMenuCommand(const RE::SCRIPT_PARAMETER*, const char*, RE::SCRIPT_FUNCTION::ScriptData*, RE::TESObjectREFR*, RE::TESObjectREFR*, RE::Script*, RE::ScriptLocals*, double&, std::uint32_t&);
};

