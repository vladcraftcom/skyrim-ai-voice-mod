#pragma once
// Native UI Menu Monitor, Modal Consent & Branching Dialogue Interface (M70 + M29).
// Mirrors `plugin/src/DialogueListener.cpp` (`MenuOpenCloseEvent`) & `plugin/src/SettingsMenu.h`.

#include "Types.hpp"
#include <functional>
#include <string>
#include <vector>

namespace living_world {

class IUiMenuMonitor {
public:
    using MenuStateCallback = std::function<void(const std::string& menu_name, bool is_open, const std::vector<std::string>& open_menus)>;

    virtual ~IUiMenuMonitor() = default;

    virtual bool IsBlockingMenuOpen() const = 0;
    virtual void SetMenuStateCallback(MenuStateCallback cb) = 0;
    virtual bool CloseMenu(const std::string& menu_name) = 0;
    virtual void ShowNotification(const std::string& text) = 0;
    virtual void RequestPlayerConsent(const std::string& request_id, const EntityId& npc_id, const std::string& prompt_text) = 0;
};

/// Async Letter / PDA / Datapad / Notice Board Message Renderer (M17B-C, M19).
class IAsyncMessageRenderer {
public:
    using MessageOpenedCallback = std::function<void(const std::string& form_id, const std::string& title, bool is_custom_note, double game_time_hours)>;

    virtual ~IAsyncMessageRenderer() = default;

    virtual CommandAckEvent DeliverAsyncMessage(const AsyncMessageCommand& cmd) = 0;
    virtual void SetMessageOpenedCallback(MessageOpenedCallback cb) = 0;
};

/// Native Quest Slot Bridge (M19/M26) & Optional Debug Overlay / Dev Automation Bridge.
class INativeQuestBridge {
public:
    virtual ~INativeQuestBridge() = default;

    virtual CommandAckEvent BindQuestSlot(const std::string& request_id, const std::string& quest_id, const std::string& title, const std::string& objective) = 0;
    virtual CommandAckEvent AdvanceQuestSlot(const std::string& request_id, const std::string& quest_id, const std::string& objective) = 0;
    virtual CommandAckEvent CompleteQuestSlot(const std::string& request_id, const std::string& quest_id) = 0;
    virtual CommandAckEvent FailQuestSlot(const std::string& request_id, const std::string& quest_id) = 0;
};

class IDebugOverlay {
public:
    virtual ~IDebugOverlay() = default;

    virtual void PushDebugEvent(const std::string& category, const std::string& message) = 0;
    virtual void ShowConsoleNotice(const std::string& message) = 0;
};

} // namespace living_world
