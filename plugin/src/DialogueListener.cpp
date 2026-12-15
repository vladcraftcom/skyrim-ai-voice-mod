#include "DialogueListener.h"
#include "AudioDeviceManager.h"
#include "SidecarClient.h"
#include "WitnessResolver.h"
#include "SKSE/API.h"
#include "SKSE/Logger.h"
#include "RE/C/Calendar.h"
#include "RE/M/MenuTopicManager.h"
#include "RE/S/SendHUDMessage.h"
#include "RE/T/TESActivateEvent.h"
#include "RE/S/ScriptEventSourceHolder.h"
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <chrono>
#include <thread>
#include <sstream>
#include <iomanip>
#include <fstream>
#include <filesystem>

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

DialogueListener* DialogueListener::GetSingleton() {
    static DialogueListener instance;
    return &instance;
}

RE::BSEventNotifyControl DialogueListener::ProcessEvent(
    const RE::MenuOpenCloseEvent* event,
    RE::BSTEventSource<RE::MenuOpenCloseEvent>*
) {
    if (!event || event->menuName.empty()) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Проверяем открытие DialogueMenu
    if (event->menuName == RE::DialogueMenu::MENU_NAME && event->opening) {
        WriteDebugFile("DialogueListener: DialogueMenu opened");
        inDialogue_.store(true);
        StartMicHotkeyWatcher();

        auto dev = AudioDeviceManager::GetSingleton()->GetDefaultInputDevice();
        std::string devName = dev.deviceName.empty() ? "No Mic Detected" : dev.deviceName;
        std::string hint = std::string("[AI Mic: ") + (micArmed_.load() ? "ON" : "OFF") +
                           " | Press V to toggle (" + devName + ")]";
        RE::SendHUDMessage::ShowHUDMessage(hint.c_str());
        
        auto* player = RE::PlayerCharacter::GetSingleton();
        if (!player) {
            WriteDebugFile("DialogueListener: WARNING - player is null");
            return RE::BSEventNotifyControl::kContinue;
        }
        
        // Получаем цель диалога через MenuTopicManager
        auto* topicManager = RE::MenuTopicManager::GetSingleton();
        if (!topicManager) {
            WriteDebugFile("DialogueListener: WARNING - topicManager is null");
            return RE::BSEventNotifyControl::kContinue;
        }
        
        // Получаем speaker из MenuTopicManager
        auto speakerHandle = topicManager->speaker;
        if (!speakerHandle) {
            WriteDebugFile("DialogueListener: WARNING - speaker handle is null");
            return RE::BSEventNotifyControl::kContinue;
        }
        
        auto speakerPtr = speakerHandle.get();
        if (!speakerPtr) {
            WriteDebugFile("DialogueListener: WARNING - speaker pointer is null");
            return RE::BSEventNotifyControl::kContinue;
        }
        
        auto* speaker = speakerPtr.get();
        if (!speaker) {
            WriteDebugFile("DialogueListener: WARNING - speaker is null");
            return RE::BSEventNotifyControl::kContinue;
        }
        
        auto* actor = speaker->As<RE::Actor>();
        if (actor) {
            HandleDialogueWithNPC(actor, "Dialogue started");
        } else {
            WriteDebugFile("DialogueListener: WARNING - speaker is not an Actor");
            SKSE::log::warn("Speaker is not an Actor");
        }
    } else if (event->menuName == RE::DialogueMenu::MENU_NAME && !event->opening) {
        inDialogue_.store(false);
        micArmed_.store(false);
        double gt = 0.0;
        if (auto* cal = RE::Calendar::GetSingleton()) {
            gt = static_cast<double>(cal->GetHoursPassed());
        }
        SidecarClient::GetSingleton()->SendDialogueEnded("", gt);
        WriteDebugFile("DialogueListener: DialogueMenu closed (mic disarmed, dialogue_ended sent)");
        SKSE::log::info("DialogueMenu closed");
    }
    
    return RE::BSEventNotifyControl::kContinue;
}

void DialogueListener::ToggleDialogueMic() {
    const bool nowOn = !micArmed_.load();
    micArmed_.store(nowOn);
    auto dev = AudioDeviceManager::GetSingleton()->GetDefaultInputDevice();
    std::string devName = dev.deviceName.empty() ? "No Mic Detected" : dev.deviceName;
    std::string msg = nowOn
        ? ("[AI Mic: ON — " + devName + " (STT capture hook ready)]")
        : "[AI Mic: OFF]";
    WriteDebugFile("DialogueListener: " + msg);
    if (auto* tasks = SKSE::GetTaskInterface()) {
        tasks->AddTask([msg]() {
            RE::SendHUDMessage::ShowHUDMessage(msg.c_str());
        });
    }
}

void DialogueListener::StartMicHotkeyWatcher() {
    if (watcherStarted_.exchange(true)) {
        return;
    }
    std::thread([this]() {
        bool prevDown = false;
        while (true) {
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            if (!inDialogue_.load()) {
                prevDown = false;
                continue;
            }
            const bool down = (GetAsyncKeyState('V') & 0x8000) != 0;
            if (down && !prevDown) {
                ToggleDialogueMic();
            }
            prevDown = down;
        }
    }).detach();
}

RE::BSEventNotifyControl DialogueListener::ProcessEvent(
    const RE::TESActivateEvent* event,
    RE::BSTEventSource<RE::TESActivateEvent>*
) {
    if (!event || !event->objectActivated || !event->actionRef) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Проверяем, что активирующий объект - это игрок
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Проверяем, что actionRef - это игрок (то есть игрок активирует объект)
    auto* actionActor = event->actionRef->As<RE::Actor>();
    if (!actionActor || actionActor != player) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Проверяем, что активируемый объект - это Actor (NPC)
    auto* activatedActor = event->objectActivated->As<RE::Actor>();
    if (!activatedActor) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Игнорируем активацию самого себя и трупов (INV-4 / journal#98: лут трупа не должен греть ИИ)
    if (activatedActor == player || activatedActor->IsDead()) {
        return RE::BSEventNotifyControl::kContinue;
    }
    
    // Обрабатываем активацию NPC
    WriteDebugFile("DialogueListener: NPC activation detected (E key pressed)");
    HandleDialogueWithNPC(activatedActor, "Activation");
    
    return RE::BSEventNotifyControl::kContinue;
}

void DialogueListener::HandleDialogueWithNPC(RE::Actor* npc, const std::string& eventType) {
    if (!npc || npc->IsDead()) {
        return;
    }
    
    std::string npcName = npc->GetName();
    RE::FormID formID = npc->GetFormID();
    
    std::stringstream debugMsg;
    debugMsg << "DialogueListener: " << eventType << " - NPC: " << npcName 
             << " (FormID: 0x" << std::hex << std::uppercase << std::setfill('0') 
             << std::setw(8) << formID << ")";
    WriteDebugFile(debugMsg.str());
    
    // Логируем в файл
    SKSE::log::info(
        "{} - NPC: {} (FormID: {:X})",
        eventType,
        npcName,
        formID
    );
    
    // Выводим в консоль игры
    auto* console = RE::ConsoleLog::GetSingleton();
    if (console) {
        std::string message = "SkyrimAIVoiceMod: " + eventType + " - " + npcName;
        console->Print(message.c_str());
        
        std::stringstream ss;
        ss << "  FormID: 0x" << std::hex << std::uppercase << std::setfill('0') << std::setw(8) << formID;
        console->Print(ss.str().c_str());
    }

    // Отправляем событие в Rust sidecar по WebSocket с ~10м свидетелями разговора (INV-1 / P-2 / wall-attenuated Hearing)
    std::string formIdHex = WitnessResolver::FormatFormId(formID);
    std::string locationId = WitnessResolver::ResolveLocationId(npc);
    auto nearbyWitnesses = WitnessResolver::ResolveWitnesses(npc, 10.0f, WitnessChannel::Hearing, formID);
    if (std::find(nearbyWitnesses.begin(), nearbyWitnesses.end(), formIdHex) == nearbyWitnesses.end()) {
        nearbyWitnesses.push_back(formIdHex);
    }
    double gameHours = 0.0;
    if (auto* cal = RE::Calendar::GetSingleton()) {
        gameHours = static_cast<double>(cal->GetHoursPassed());
    }

    auto* sidecar = SidecarClient::GetSingleton();
    sidecar->SendGameTimeAdvanced(gameHours);
    if (eventType == "Dialogue started") {
        sidecar->SendDialogueStarted(formIdHex, npcName, locationId, gameHours, nearbyWitnesses);
    } else {
        sidecar->SendNpcActivated(formIdHex, npcName, locationId, gameHours, nearbyWitnesses);
    }
}
