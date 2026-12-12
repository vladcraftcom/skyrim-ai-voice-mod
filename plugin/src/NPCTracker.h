#pragma once
#include "RE/Skyrim.h"
#include <vector>
#include <memory>

struct TrackedNPC {
    RE::Actor* actor;
    float distance;
    bool isAttentive;  // Обращает ли внимание на игрока
    
    TrackedNPC(RE::Actor* a, float d) : actor(a), distance(d), isAttentive(false) {}
};

class NPCTracker {
public:
    static NPCTracker* GetSingleton();
    
    // Обновить список ближайших NPC
    void UpdateNearbyNPCs();
    
    // Получить список отслеживаемых NPC
    const std::vector<TrackedNPC>& GetTrackedNPCs() const { return trackedNPCs; }
    
    // Очистить список отслеживаемых NPC
    void ClearTrackedNPCs() { trackedNPCs.clear(); }
    
    // Получить количество отслеживаемых NPC
    size_t GetTrackedCount() const { return trackedNPCs.size(); }
    
private:
    NPCTracker() = default;
    NPCTracker(const NPCTracker&) = delete;
    NPCTracker& operator=(const NPCTracker&) = delete;
    
    std::vector<TrackedNPC> trackedNPCs;
    
    // Вычислить расстояние между двумя позициями
    float CalculateDistance(const RE::NiPoint3& pos1, const RE::NiPoint3& pos2) const;
    
    // Проверить, является ли Actor валидным NPC для отслеживания
    bool IsValidNPC(RE::Actor* actor) const;
};

