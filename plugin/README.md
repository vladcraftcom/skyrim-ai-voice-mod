# Skyrim AI Voice Mod - SKSE Plugin

Плагин для перехвата событий диалога в Skyrim (Этап 1).

## Требования

- **Visual Studio 2022** с компонентами:
  - Desktop development with C++
  - MSVC v143
  - Windows 10/11 SDK
- **CMake** (версия 3.20+)
- **CommonLibSSE NG** (нужно скачать отдельно)
- **SKSE64** (уже установлен)

## Установка CommonLibSSE NG

1. Клонируй репозиторий:
```bash
git clone https://github.com/CharmedBaryon/CommonLibSSE-NG.git
```

2. Или скачай архив с GitHub и распакуй в удобное место (например, `C:\Modding\CommonLibSSE-NG\`)

## Сборка плагина

### Быстрый способ (рекомендуется)

1. Запусти `setup.bat` — проверит и установит все зависимости:
```bash
cd plugin
setup.bat
```

2. Запусти `build.bat` — соберёт проект:
```bash
build.bat
```

3. Скомпилированный `.dll` будет в `build\Release\SkyrimAIVoiceMod.dll`

### Ручной способ

1. Открой **Developer Command Prompt for VS 2022** (или PowerShell с загруженными переменными VS)

2. Перейди в папку `plugin`:
```bash
cd plugin
```

3. Создай папку для сборки:
```bash
mkdir build
cd build
```

4. Запусти CMake (укажи путь к CommonLibSSE NG):
```bash
cmake .. -DCommonLibSSE_PATH="..\..\tools\CommonLibSSE-NG"
```

5. Собери проект:
```bash
cmake --build . --config Release
```

6. Скомпилированный `.dll` будет в `build\Release\SkyrimAIVoiceMod.dll`

## Установка в игру

1. Скопируй `SkyrimAIVoiceMod.dll` в папку:
   ```
   D:\Games\The Elder Scrolls V Skyrim Anniversary Edition\Data\SKSE\Plugins\
   ```
   (создай папки `SKSE\Plugins\` если их нет)

2. Или установи через MO2 как мод:
   - Создай структуру:
     ```
     SkyrimAIVoiceMod\
       SKSE\
         Plugins\
           SkyrimAIVoiceMod.dll
     ```
   - Упакуй в `.zip` и установи через MO2

## Проверка работы

1. Запусти игру через **SKSE** (через MO2)

2. Начни диалог с любым NPC

3. Открой консоль (`~`) — должно появиться сообщение:
   ```
   SkyrimAIVoiceMod: Dialogue with [Имя NPC]
   ```

4. Проверь лог-файл:
   ```
   Documents\My Games\Skyrim Special Edition\SKSE\SkyrimAIVoiceMod.log
   ```

## Структура проекта

```
plugin/
├── src/
│   ├── main.cpp              # Точка входа плагина
│   ├── DialogueListener.h    # Заголовок для перехвата событий
│   └── DialogueListener.cpp  # Реализация перехвата DialogueMenu
├── CMakeLists.txt            # Конфигурация сборки
└── README.md                 # Этот файл
```

## Следующие шаги

После успешной проверки переходим к **Этапу 2**: добавление HTTP-клиента для отправки запросов на локальный сервер.

