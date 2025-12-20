#pragma once
#include "RE/Skyrim.h"

class DialogueListener : 
    public RE::BSTEventSink<RE::MenuOpenCloseEvent>,
    public RE::BSTEventSink<RE::TESActivateEvent> {
public:
    static DialogueListener* GetSingleton();
    
    // Обработка открытия диалогового меню
    RE::BSEventNotifyControl ProcessEvent(
        const RE::MenuOpenCloseEvent* event,
        RE::BSTEventSource<RE::MenuOpenCloseEvent>* source
    ) override;
    
    // Обработка активации NPC (нажатие E)
    RE::BSEventNotifyControl ProcessEvent(
        const RE::TESActivateEvent* event,
        RE::BSTEventSource<RE::TESActivateEvent>* source
    ) override;
    
private:
    DialogueListener() = default;
    DialogueListener(const DialogueListener&) = delete;
    DialogueListener& operator=(const DialogueListener&) = delete;
    
    // Общая функция для обработки диалога с NPC
    void HandleDialogueWithNPC(RE::Actor* npc, const std::string& eventType);
};

