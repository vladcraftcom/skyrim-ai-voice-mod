#pragma once
#include "RE/Skyrim.h"
#include "NPCTracker.h"
#include <vector>

class AttentionController {
public:
    static AttentionController* GetSingleton();
    
    // Заставить NPC обратить внимание на игрока (повернуться к нему)
    void MakeNPCAttentive(RE::Actor* npc);
    
    // Снять внимание с NPC (вернуть обычное поведение)
    void ReleaseNPCAttention(RE::Actor* npc);
    
    // Обновить внимание всех отслеживаемых NPC
    void UpdateAllNPCsAttention();
    
    // Очистить внимание всех NPC
    void ClearAllAttention();
    
private:
    AttentionController() = default;
    AttentionController(const AttentionController&) = delete;
    AttentionController& operator=(const AttentionController&) = delete;
    
    std::vector<RE::Actor*> attentiveNPCs;  // NPC, которые обращают внимание на игрока
    
    // Заставить NPC повернуться к цели
    void MakeNPCLookAt(RE::Actor* npc, RE::Actor* target);
};

