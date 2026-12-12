#pragma once
#include "RE/Skyrim.h"
#include <string>

class SettingsMenu {
public:
    static SettingsMenu* GetSingleton();
    
    // Показать приветственное окно при загрузке игры
    void ShowWelcomeMessage();
    
    // Открыть меню настроек
    void OpenSettingsMenu();
    
    // Закрыть меню настроек
    void CloseSettingsMenu();
    
    // Проверить, открыто ли меню
    bool IsMenuOpen() const { return menuOpen; }
    
    // Обновление меню (вызывается каждый кадр, если меню открыто)
    void Update();
    
private:
    SettingsMenu() = default;
    SettingsMenu(const SettingsMenu&) = delete;
    SettingsMenu& operator=(const SettingsMenu&) = delete;
    
    bool menuOpen = false;
    bool welcomeShown = false;
    
    // Показать сообщение через консоль (временное решение)
    void ShowConsoleMessage(const std::string& message);
};

