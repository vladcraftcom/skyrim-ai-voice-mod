#include "AttentionController.h"
#include "NPCTracker.h"
#include "SettingsManager.h"
#include "SKSE/Logger.h"
#include <algorithm>
#include <cmath>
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

AttentionController* AttentionController::GetSingleton() {
    static AttentionController instance;
    return &instance;
}

void AttentionController::MakeNPCLookAt(RE::Actor* npc, RE::Actor* target) {
    if (!npc || !target) {
        return;
    }
    
    // Получаем позицию цели
    RE::NiPoint3 targetPos = target->GetPosition();
    
    // Получаем позицию NPC
    RE::NiPoint3 npcPos = npc->GetPosition();
    
    // Вычисляем направление к цели
    RE::NiPoint3 direction;
    direction.x = targetPos.x - npcPos.x;
    direction.y = targetPos.y - npcPos.y;
    direction.z = targetPos.z - npcPos.z;
    
    // Нормализуем направление (только для горизонтальной плоскости)
    float length = std::sqrt(direction.x * direction.x + direction.y * direction.y);
    if (length > 0.0f) {
        direction.x /= length;
        direction.y /= length;
    }
    
    // Вычисляем угол поворота (в радианах)
    // В Skyrim угол Z - это поворот вокруг вертикальной оси (Y в мировых координатах)
    // atan2 возвращает угол от -PI до PI, но SetRotationZ может ожидать другой формат
    float angleZ = std::atan2(direction.y, direction.x);
    
    // Конвертируем в градусы (если нужно) или используем напрямую
    // SetHeading принимает угол поворота вокруг оси Z в радианах (бывший SetRotationZ)
    npc->SetHeading(angleZ);
    
    // Также можно использовать SetRotationX для наклона (если нужно смотреть вверх/вниз)
    // float angleX = std::atan2(-direction.z, std::sqrt(direction.x * direction.x + direction.y * direction.y));
    // npc->SetRotationX(angleX);
}

void AttentionController::MakeNPCAttentive(RE::Actor* npc) {
    if (!npc) {
        return;
    }
    
    // Проверяем, не добавлен ли уже этот NPC
    auto it = std::find(attentiveNPCs.begin(), attentiveNPCs.end(), npc);
    if (it != attentiveNPCs.end()) {
        return;  // Уже обращает внимание
    }
    
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (!player) {
        return;
    }
    
    // Заставляем NPC повернуться к игроку
    MakeNPCLookAt(npc, player);
    
    // Добавляем в список
    attentiveNPCs.push_back(npc);
    
    std::string npcName = npc->GetName();
    WriteDebugFile("AttentionController: Made NPC attentive - " + npcName);
    SKSE::log::info("AttentionController: Made NPC attentive - {}", npcName);
}

void AttentionController::ReleaseNPCAttention(RE::Actor* npc) {
    if (!npc) {
        return;
    }
    
    // Удаляем из списка
    auto it = std::find(attentiveNPCs.begin(), attentiveNPCs.end(), npc);
    if (it != attentiveNPCs.end()) {
        attentiveNPCs.erase(it);
        
        std::string npcName = npc->GetName();
        WriteDebugFile("AttentionController: Released NPC attention - " + npcName);
        SKSE::log::info("AttentionController: Released NPC attention - {}", npcName);
    }
}

void AttentionController::UpdateAllNPCsAttention() {
    auto* settings = SettingsManager::GetSingleton();
    if (!settings->IsVoiceModeEnabled()) {
        ClearAllAttention();
        return;
    }
    
    auto* tracker = NPCTracker::GetSingleton();
    tracker->UpdateNearbyNPCs();
    
    const auto& trackedNPCs = tracker->GetTrackedNPCs();
    
    // Добавляем внимание для новых NPC
    for (const auto& tracked : trackedNPCs) {
        if (tracked.actor) {
            MakeNPCAttentive(tracked.actor);
        }
    }
    
    // Удаляем внимание для NPC, которые больше не отслеживаются
    auto it = attentiveNPCs.begin();
    while (it != attentiveNPCs.end()) {
        bool stillTracked = false;
        for (const auto& tracked : trackedNPCs) {
            if (tracked.actor == *it) {
                stillTracked = true;
                break;
            }
        }
        
        if (!stillTracked) {
            it = attentiveNPCs.erase(it);
        } else {
            ++it;
        }
    }
    
    // Обновляем поворот для всех внимательных NPC
    auto* player = RE::PlayerCharacter::GetSingleton();
    if (player) {
        for (auto* npc : attentiveNPCs) {
            if (npc && !npc->IsDead()) {
                MakeNPCLookAt(npc, player);
            }
        }
    }
}

void AttentionController::ClearAllAttention() {
    attentiveNPCs.clear();
    WriteDebugFile("AttentionController: Cleared all attention");
    SKSE::log::info("AttentionController: Cleared all attention");
}

