#include "NPCTracker.h"
#include "SettingsManager.h"
#include "SKSE/Logger.h"
#include <algorithm>
#include <cmath>
#include <sstream>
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

NPCTracker* NPCTracker::GetSingleton() {
    static NPCTracker instance;
    return &instance;
}

float NPCTracker::CalculateDistance(const RE::NiPoint3& pos1, const RE::NiPoint3& pos2) const {
    float dx = pos1.x - pos2.x;
    float dy = pos1.y - pos2.y;
    float dz = pos1.z - pos2.z;
    return std::sqrt(dx * dx + dy * dy + dz * dz);
}

bool NPCTracker::IsValidNPC(RE::Actor* actor) const {
    if (!actor) {
        return false;
    }
    
    // Игнорируем самого игрока
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (actor == player) {
        return false;
    }
    
    // Проверяем, что это живой Actor (не мертвый)
    if (actor->IsDead()) {
        return false;
    }
    
    // Проверяем, что это NPC (не животное, если нужно)
    // Можно добавить дополнительные проверки
    
    return true;
}

void NPCTracker::UpdateNearbyNPCs() {
    trackedNPCs.clear();
    
    auto* settings = SettingsManager::GetSingleton();
    if (!settings->IsVoiceModeEnabled()) {
        return;
    }
    
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player) {
        return;
    }
    
    // Получаем позицию игрока
    RE::NiPoint3 playerPos = player->GetPosition();
    
    float trackingRadius = settings->GetTrackingRadius();
    uint32_t maxNPCs = settings->GetMaxTrackedNPCs();
    
    // Получаем все Actor в радиусе
    // Используем TESObjectCELL для получения объектов в текущей ячейке
    auto* currentCell = player->GetParentCell();
    if (!currentCell) {
        return;
    }
    
    std::vector<TrackedNPC> candidates;
    
    // Итерируемся по всем объектам в ячейке
    for (auto& ref : currentCell->GetRuntimeData().references) {
        if (!ref) {
            continue;
        }
        
        auto* actor = ref->As<RE::Actor>();
        if (!IsValidNPC(actor)) {
            continue;
        }
        
        RE::NiPoint3 actorPos = actor->GetPosition();
        
        float distance = CalculateDistance(playerPos, actorPos);
        if (distance <= trackingRadius) {
            candidates.emplace_back(actor, distance);
        }
    }
    
    // Сортируем по расстоянию (ближайшие первыми)
    std::sort(candidates.begin(), candidates.end(), 
        [](const TrackedNPC& a, const TrackedNPC& b) {
            return a.distance < b.distance;
        });
    
    // Берем только ближайших NPC (до maxTrackedNPCs)
    for (size_t i = 0; i < candidates.size() && i < maxNPCs; ++i) {
        trackedNPCs.push_back(candidates[i]);
    }
    
    if (!trackedNPCs.empty()) {
        std::stringstream msg;
        msg << "NPCTracker: Found " << trackedNPCs.size() << " nearby NPCs";
        WriteDebugFile(msg.str());
        SKSE::log::info("NPCTracker: Found {} nearby NPCs", trackedNPCs.size());
    }
}

