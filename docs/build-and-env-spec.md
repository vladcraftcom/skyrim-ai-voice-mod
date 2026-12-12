# Спецификация окружения, зависимостей и сборки (Skyrim SE Steam 1.7.104.0)

> Актуально на: 2026-12-12  
> Связанные записи журнала: `journal#1`

---

## 1. Целевая платформа и проверенные версии

| Компонент | Версия | Путь / Источник | Примечания |
|---|---|---|---|
| **Skyrim Special Edition (Steam)** | `1.7.104.0` | `C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\SkyrimSE.exe` | SHA-256: `846efccf0c1374d71f892907f46549560f2fcb0a75cb87a3eed438baa0f1402f` |
| **SKSE64 (Steam AE)** | `2.3.1` (`runtime 01070680`) | Nexus Mods `#30379` → распаковано в `tools/skse64_2_03_01/` и установлено в папку игры | Файлы в корне игры: `skse64_loader.exe`, `skse64_1_7_104.dll`, `Data/Scripts/*` |
| **Address Library for SKSE Plugins** | All-in-One `v13` | Nexus Mods `#32444` → распаковано в `tools/AddressLibrary_v13/` и установлено в `Data/SKSE/Plugins/` | Обязателен файл `versionlib-1-7-104-0.bin` |
| **CommonLibSSE-NG** | `v20.0.0` (`98f770bf`, ветка `ng`) | `https://github.com/alandtse/CommonLibSSE-NG.git` (сабмодуль `tools/CommonLibSSE-NG`) | Активный форк с поддержкой `1.7.104.0` |
| **Visual Studio / MSVC** | VS Community 2026 (`18.13.12503.80`), `cl.exe 19.52.37032 x64` | `C:\Program Files\Microsoft Visual Studio\18\Community` | Ищется динамически через `vswhere.exe` |
| **CMake** | `4.4.4` | `C:\Program Files\CMake\bin\cmake.exe` | Установлен через `winget` (`Kitware.CMake`) |
| **7-Zip** | `26.06 (x64)` | `C:\Program Files\7-Zip\7z.exe` | Установлен через `winget` (`7zip.7zip`) |
| **Mod Organizer 2** | `2.5.2` | `tools/Mod Organizer 2-6194-2-5-2-1722760304.exe` | Последний стабильный релиз |

---

## 2. Критические нюансы совместимости (на что нельзя наступать)

### 2.1. Steam `1.7.104.0` vs старый GOG `1.6.1179.0`
- В репозитории раньше лежали архивы от GOG `1.6.1179.0` (`SKSE64 GOG 2.2.6`, `Address Library v11`, сабмодуль `CharmedBaryon/CommonLibSSE-NG` от `2024-09-04`). Они **несовместимы** со Steam `1.7.104.0` — падают с `REL/Relocation.h` / `failed to open address library file`.
- `CharmedBaryon/CommonLibSSE-NG` не обновлялся с сентября 2024. Сабмодуль в `.gitmodules` переключён на `alandtse/CommonLibSSE-NG` (`branch = ng`, тег `v20.0.0`).
- **Путь к логам и настройкам Steam:**
  `%USERPROFILE%\Documents\My Games\Skyrim Special Edition\SKSE\`
  (НЕ `Skyrim Special Edition GOG`!). Все захардкоженные пути в `plugin/src/` переведены на `Skyrim Special Edition`.

### 2.2. Нюансы сборки CMake + `CommonLibSSE-NG v20.0.0`
1. **Стандарт C++23 обязателен:** `set(CMAKE_CXX_STANDARD 23)` в `plugin/CMakeLists.txt` (`CommonLibSSE-NG v20.0.0` требует `cxx_std_23`).
2. **`spdlog v1.16.0` и флаги `wchar`:**
   - **НУЖНО:** `set(SPDLOG_WCHAR_SUPPORT ON CACHE BOOL "" FORCE)`
   - **НЕЛЬЗЯ включать:** `set(SPDLOG_WCHAR_FILENAMES OFF CACHE BOOL "" FORCE)`
   - *Причина:* при `SPDLOG_WCHAR_FILENAMES=ON` тип `spdlog::filename_t` становится `std::wstring`, и сборка `CommonLibSSE-NG/src/SKSE/Logger.cpp` падает с ошибкой конвертации `std::string` → `const spdlog::filename_t &`.
3. **`DirectXTK` (`oct2025`) — обязательная зависимость `v20.0.0`:**
   - `CommonLibSSE-NG` вызывает `find_package(directxtk CONFIG REQUIRED)` и линкует `Microsoft::DirectXTK`.
   - Подтягивается через `FetchContent` (`https://github.com/microsoft/DirectXTK.git`, тег `oct2025`, с `BUILD_TOOLS=OFF`, `BUILD_XAUDIO_WIN10/8/7=OFF`) + генерируемый shim `directxtkConfig.cmake`, создающий алиас `Microsoft::DirectXTK -> DirectXTK`.
4. **Флаг `-DENABLE_SKYRIM_VR=OFF`:**
   - При `ENABLE_SKYRIM_VR=ON` требуется инициализированный сабмодуль `extern/openvr` (иначе `BSVRInterface.h` падает на `#include <openvr.h>`). Для Steam SE/AE всегда собираем с `-DENABLE_SKYRIM_VR=OFF`.
5. **Флаг `-DCOMMONLIB_ENABLE_IPO=OFF`:**
   - Отключает LTCG/IPO на уровне статической библиотеки `CommonLibSSE` — заметно ускоряет локальную перелинковку в Release.
6. **Относительный путь `CommonLibSSE_PATH`:**
   - В `plugin/CMakeLists.txt` `add_subdirectory` резолвится относительно `plugin/` (а не `plugin/build/`), поэтому путь по умолчанию установлен в `${CMAKE_CURRENT_SOURCE_DIR}/../tools/CommonLibSSE-NG` с нормализацией через `get_filename_component(... ABSOLUTE)`.
7. **Поиск Visual Studio (`vswhere.exe`):**
   - `plugin/build.bat` использует `%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`, поэтому автоматически находит VS 2022, VS 2026 и Build Tools без захардкоженных версий.
8. **Время сборки и кэш `plugin/build/`:**
   - Первая компиляция `CommonLibSSE-NG` из исходников занимает ~10–13 минут.
   - Не удаляй `plugin/build/` без необходимости: все последующие пересборки нашего плагина инкрементальные и занимают несколько секунд.

---

## 3. Команды сборки и установки

### Ручная сборка (PowerShell)
```powershell
$env:PATH = "C:\Program Files\CMake\bin;" + $env:PATH

cmake -S plugin -B plugin\build -A x64 `
  -DBUILD_TESTS=OFF `
  -DENABLE_SKYRIM_VR=OFF `
  -DCOMMONLIB_ENABLE_IPO=OFF

cmake --build plugin\build --config Release --parallel
```
Выходной артефакт: `plugin\build\Release\SkyrimAIVoiceMod.dll`.

### Установка в игру (прямой dev-деплой)
Скопировать `plugin\build\Release\SkyrimAIVoiceMod.dll` в:
```
C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\SKSE\Plugins\
```

### Проверка запуска в игре
1. Запустить Steam.
2. Запустить `C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\skse64_loader.exe`.
3. В консоли игры (`~`):
   - `getskseversion` → должно вывести `SKSE64 version: 2.3.1, ... runtime 01070680`.
   - При загрузке плагина в консоли появляется приветствие мода, а в `Documents\My Games\Skyrim Special Edition\SKSE\` обновляются `skse64.log` и `SkyrimAIVoiceMod_debug.txt`.

---

## 4. Известный техдолг текущего C++ прототипа (Этап 1)
- `WriteDebugFile()` продублирована в 9 файлах (вынести в единый модуль логирования на базе `SKSE::log`).
- `VoiceModeManager::Update()` нигде не вызывается (нет тик-хука).
- `ConsoleCommands.cpp` не подключен в `CMakeLists.txt`, `RegisterCommands()` — заглушка.
- `NPCTracker` и `AttentionController` хранят сырые `RE::Actor*` вместо `RE::ActorHandle` (риск dangling pointer при смене ячейки).
- `AudioDeviceManager::EnumerateInputDevices()` вызывает `CoUninitialize()` даже при `hr == RPC_E_CHANGED_MODE`.
- `AttentionController::MakeNPCLookAt()` использует `atan2(dy, dx)` вместо принятой в Skyrim оси `+Y` (`atan2(dx, dy)`).
- После перехода к Rust sidecar-архитектуре (`journal#5`) большая часть логики (включая захват микрофона, настройки, AI-пайплайн) переедет в Rust, а SKSE-плагин станет максимально тонким `SkyrimGameAdapter`.
