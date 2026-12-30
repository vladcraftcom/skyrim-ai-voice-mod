#include "DialogueListener.h"
#include "ArtifactRuntimeTracker.h"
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

    // M70-2 (journal#1197, #1199): Emit native UI menu open/close state to Rust sidecar so
    // dev/test agents can see and close blocking overlays without synthetic keyboard input.
    {
        const std::string_view mname(event->menuName.c_str(), event->menuName.size());
        if (mname == "GiftMenu" || mname == "ContainerMenu" || mname == "BarterMenu" ||
            mname == "TweenMenu" || mname == "InventoryMenu" || mname == "MagicMenu" ||
            mname == "MapMenu" || mname == "StatsMenu" || mname == "MessageBoxMenu" ||
            mname == "Main Menu") {
            SidecarClient::GetSingleton()->SendUiMenuStateChanged(std::string(mname), event->opening);
        }
    }
    
    // Проверяем открытие DialogueMenu
    if (event->menuName == RE::DialogueMenu::MENU_NAME && event->opening) {
        WriteDebugFile("DialogueListener: DialogueMenu opened");
        inDialogue_.store(true);
        StartMicHotkeyWatcher();

        auto dev = AudioDeviceManager::GetSingleton()->GetDefaultInputDevice();
        std::string devName = dev.deviceName.empty() ? "No Mic Detected" : dev.deviceName;
        std::string hint = "[AI Mic: Hold V / DualSense Mic to talk (" + devName + ")]";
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
    // Kept for legacy command compatibility; primary UX is Hold-to-Talk (M38-2).
    const bool nowOn = !micArmed_.load();
    micArmed_.store(nowOn);
}

void DialogueListener::StartMicHotkeyWatcher() {
    if (watcherStarted_.exchange(true)) {
        return;
    }
    AudioDeviceManager::GetSingleton()->StartDualSenseMicMonitor();
    std::thread([this]() {
        bool wasHeld = false;
        std::string pttStaffArtifactId;
        bool wasStaffBtnDown = false;
        bool staffMicActive = false;
        std::string activeStaffArtifactId;
        std::string activeStaffName;
        auto staffPressStart = std::chrono::steady_clock::now();
        auto lastHudRefresh = std::chrono::steady_clock::now();

        auto showHud = [](const std::string& msg) {
            if (auto* tasks = SKSE::GetTaskInterface()) {
                tasks->AddTask([msg]() {
                    RE::SendHUDMessage::ShowHUDMessage(msg.c_str());
                });
            }
        };

        auto isBlockingMenuOpen = []() -> bool {
            auto* ui = RE::UI::GetSingleton();
            if (!ui) return true;
            return ui->IsMenuOpen(RE::Console::MENU_NAME) ||
                   ui->IsMenuOpen(RE::MainMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::JournalMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::InventoryMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::BookMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::MapMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::LoadingMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::MessageBoxMenu::MENU_NAME) ||
                   ui->IsMenuOpen(RE::SleepWaitMenu::MENU_NAME);
        };

        while (true) {
            std::this_thread::sleep_for(std::chrono::milliseconds(25));
            auto* audio = AudioDeviceManager::GetSingleton();

            const bool keyVDown = (GetAsyncKeyState('V') & 0x8000) != 0;
            const bool dualSenseMicDown = audio->IsDualSenseMicHeld();
            const bool pttHeld = (keyVDown || dualSenseMicDown) && !isBlockingMenuOpen();

            if (pttHeld && !wasHeld) {
                // Push-to-Talk PRESSED: start WinMM 16kHz mono capture + 50% translucent crosshair mic icon.
                // If an interactive RemoteNpcLink AI Staff is currently equipped in either hand, route Hold-V /
                // DualSense Mic directly through that staff's `artifact_id` for reliable remote voice on Linux & PC!
                pttStaffArtifactId.clear();
                auto* tracker = ArtifactRuntimeTracker::GetSingleton();
                auto* player = RE::PlayerCharacter::GetSingleton();
                const bool weaponDrawn = player && player->AsActorState() && player->AsActorState()->IsWeaponDrawn();
                if (weaponDrawn && tracker->HasInteractiveArtifacts()) {
                    bool inLeft = false;
                    auto equipped = tracker->FindEquippedOnPlayer(player, inLeft);
                    if (equipped.has_value() && equipped->supportsHoldMic) {
                        pttStaffArtifactId = equipped->artifactId;
                        showHud("[" + equipped->customName + "] Связь активна...");
                    }
                }
                if (audio->StartPttCapture()) {
                    micArmed_.store(true);
                    audio->SetMicHudOverlayVisible(true);
                    lastHudRefresh = std::chrono::steady_clock::now();
                    WriteDebugFile("DialogueListener: PTT START (" +
                                   std::string(dualSenseMicDown ? "DualSense Mic" : "Key V") +
                                   (pttStaffArtifactId.empty() ? "" : " | Staff=" + pttStaffArtifactId) + ")");
                } else {
                    pttStaffArtifactId.clear();
                    WriteDebugFile("DialogueListener: PTT failed to open Windows microphone");
                    showHud("[AI Mic Error] Не удалось открыть микрофон");
                }
            } else if (pttHeld && wasHeld) {
                // Mic icon under crosshair stays smoothly visible while held (no HUD text spam)
            } else if (!pttHeld && wasHeld) {
                // Push-to-Talk RELEASED: hide crosshair mic icon, build WAV, upload asynchronously to sidecar
                micArmed_.store(false);
                audio->SetMicHudOverlayVisible(false);
                auto wav = audio->StopPttCaptureAndBuildWav();
                std::string aid = pttStaffArtifactId;
                pttStaffArtifactId.clear();

                // Ignore accidental < 150ms taps (16000 * 2 * 0.15 = 4800 bytes PCM)
                if (wav.size() > 44 + 4800) {
                    std::thread([wav = std::move(wav), aid, showHud]() {
                        std::string resp;
                        bool ok = AudioDeviceManager::GetSingleton()->PostPttWavToSidecar(wav, &resp, aid);
                        if (!ok) {
                            showHud(aid.empty()
                                ? "[AI Mic] Ошибка отправки голоса в sidecar"
                                : "[AI Staff] Ошибка удалённой связи");
                        }
                    }).detach();
                } else {
                    WriteDebugFile("DialogueListener: PTT release too short (" + std::to_string(wav.size()) + " bytes), ignored");
                }
            }

            wasHeld = pttHeld;

            // M65-3 (journal#1146, #1149): Equipped AI Communication Staff tap-to-mark & hold-to-talk!
            auto* tracker = ArtifactRuntimeTracker::GetSingleton();
            if (tracker->HasInteractiveArtifacts() && !isBlockingMenuOpen()) {
                bool inLeftHand = false;
                auto equippedArt = tracker->FindEquippedOnPlayer(RE::PlayerCharacter::GetSingleton(), inLeftHand);
                if (equippedArt.has_value()) {
                    const int vk = inLeftHand ? VK_RBUTTON : VK_LBUTTON;
                    const bool btnDown = (GetAsyncKeyState(vk) & 0x8000) != 0;

                    if (btnDown && !wasStaffBtnDown) {
                        staffPressStart = std::chrono::steady_clock::now();
                        activeStaffArtifactId = equippedArt->artifactId;
                        activeStaffName = equippedArt->customName;
                        staffMicActive = false;
                    } else if (btnDown && wasStaffBtnDown) {
                        auto heldMs = std::chrono::duration_cast<std::chrono::milliseconds>(
                            std::chrono::steady_clock::now() - staffPressStart).count();
                        if (heldMs >= 350 && !staffMicActive && equippedArt->supportsHoldMic && !pttHeld) {
                            if (audio->StartPttCapture()) {
                                staffMicActive = true;
                                micArmed_.store(true);
                                audio->SetMicHudOverlayVisible(true);
                                showHud("[" + activeStaffName + "] Связь активна...");
                                WriteDebugFile("DialogueListener: Staff remote-mic START (" + activeStaffArtifactId + ")");
                            }
                        }
                    } else if (!btnDown && wasStaffBtnDown) {
                        if (staffMicActive) {
                            staffMicActive = false;
                            micArmed_.store(false);
                            audio->SetMicHudOverlayVisible(false);
                            auto wav = audio->StopPttCaptureAndBuildWav();
                            if (wav.size() > 44 + 4800) {
                                std::string aid = activeStaffArtifactId;
                                std::thread([wav = std::move(wav), aid, showHud]() {
                                    std::string resp;
                                    bool ok = AudioDeviceManager::GetSingleton()->PostPttWavToSidecar(wav, &resp, aid);
                                    if (!ok) {
                                        showHud("[AI Staff] Ошибка удалённой связи");
                                    }
                                }).detach();
                            }
                        } else if (equippedArt->supportsMarkTarget) {
                            // Short tap (<350ms): mark NPC under crosshair (zero damage/aggro)
                            std::string aid = activeStaffArtifactId;
                            std::string sname = activeStaffName;
                            if (auto* tasks = SKSE::GetTaskInterface()) {
                                tasks->AddTask([aid, sname]() {
                                    RE::Actor* targetActor = nullptr;
                                    if (auto* pick = RE::CrosshairPickData::GetSingleton()) {
                                        if (auto refPtr = pick->target.get()) {
                                            targetActor = refPtr->As<RE::Actor>();
                                        }
                                    }
                                    auto* player = RE::PlayerCharacter::GetSingleton();
                                    if (!targetActor || targetActor == player || targetActor->IsDead()) {
                                        RE::SendHUDMessage::ShowHUDMessage(("[" + sname + "] Наведите посох на персонажа").c_str());
                                        return;
                                    }
                                    std::string targetHex = WitnessResolver::FormatFormId(targetActor->GetFormID());
                                    const char* rawName = targetActor->GetName();
                                    std::string targetName = (rawName && rawName[0] != '\0') ? rawName : targetHex;
                                    ArtifactRuntimeTracker::GetSingleton()->UpdateLinkedActor(aid, targetHex);
                                    SidecarClient::GetSingleton()->SendArtifactBoundTarget(aid, targetHex, targetName);
                                    RE::SendHUDMessage::ShowHUDMessage(("[" + sname + "] Настроен на: " + targetName).c_str());
                                });
                            }
                        }
                    }
                    wasStaffBtnDown = btnDown;
                } else {
                    wasStaffBtnDown = false;
                }
            } else {
                wasStaffBtnDown = false;
            }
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
