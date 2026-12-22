cmake_minimum_required(VERSION 3.20)
project(SkyrimAIVoiceMod VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Загружаем spdlog (v1.16.0 с поддержкой wchar — требуется для CommonLibSSE-NG v20+)
include(FetchContent)
set(SPDLOG_WCHAR_SUPPORT ON CACHE BOOL "" FORCE)
set(SPDLOG_WCHAR_FILENAMES OFF CACHE BOOL "" FORCE)
FetchContent_Declare(
    spdlog
    GIT_REPOSITORY https://github.com/gabime/spdlog.git
    GIT_TAG        v1.16.0
    GIT_SHALLOW    TRUE
)
FetchContent_MakeAvailable(spdlog)

# Загружаем DirectXTK (требуется для CommonLibSSE-NG v20+)
set(BUILD_TOOLS OFF CACHE BOOL "" FORCE)
set(BUILD_XAUDIO_WIN10 OFF CACHE BOOL "" FORCE)
set(BUILD_XAUDIO_WIN8 OFF CACHE BOOL "" FORCE)
set(BUILD_XAUDIO_WIN7 OFF CACHE BOOL "" FORCE)
FetchContent_Declare(
    directxtk
    GIT_REPOSITORY https://github.com/microsoft/DirectXTK.git
    GIT_TAG        oct2025
    GIT_SHALLOW    TRUE
)
FetchContent_MakeAvailable(directxtk)

file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/directxtk")
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/directxtk/directxtkConfig.cmake"
    "set(directxtk_FOUND TRUE)\n"
    "if(TARGET DirectXTK AND NOT TARGET Microsoft::DirectXTK)\n"
    "    add_library(Microsoft::DirectXTK ALIAS DirectXTK)\n"
    "endif()\n"
)
set(directxtk_DIR "${CMAKE_CURRENT_BINARY_DIR}/directxtk" CACHE PATH "directxtk config directory" FORCE)

# Создаём конфигурационные файлы для find_package(CONFIG)
# CommonLibSSE-NG использует find_package(spdlog CONFIG REQUIRED)
file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/spdlog")

# Создаём правильный конфигурационный файл для find_package(CONFIG)
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/spdlog/spdlogConfig.cmake"
    "include(CMakeFindDependencyMacro)\n"
    "set(spdlog_FOUND TRUE)\n"
    "if(TARGET spdlog)\n"
    "    if(NOT TARGET spdlog::spdlog)\n"
    "        add_library(spdlog::spdlog ALIAS spdlog)\n"
    "    endif()\n"
    "else()\n"
    "    add_library(spdlog::spdlog INTERFACE IMPORTED)\n"
    "    set_target_properties(spdlog::spdlog PROPERTIES\n"
    "        INTERFACE_INCLUDE_DIRECTORIES \"${spdlog_SOURCE_DIR}/include\"\n"
    "    )\n"
    "endif()\n"
)

# Устанавливаем spdlog, чтобы он был в export set (нужно для CommonLibSSE-NG)
# ДОЛЖНО быть ДО подключения CommonLibSSE-NG
install(TARGETS spdlog
    EXPORT spdlogTargets
    LIBRARY DESTINATION lib
    ARCHIVE DESTINATION lib
    RUNTIME DESTINATION bin
    INCLUDES DESTINATION include
)

# Указываем CMake где искать spdlog (ДО подключения CommonLibSSE-NG)
set(spdlog_DIR "${CMAKE_CURRENT_BINARY_DIR}/spdlog" CACHE PATH "spdlog config directory" FORCE)
list(APPEND CMAKE_PREFIX_PATH "${CMAKE_CURRENT_BINARY_DIR}")

# Путь к CommonLibSSE NG (по умолчанию ../tools/CommonLibSSE-NG)
if(NOT DEFINED CommonLibSSE_PATH)
    set(CommonLibSSE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/../tools/CommonLibSSE-NG")
endif()
get_filename_component(CommonLibSSE_PATH "${CommonLibSSE_PATH}" ABSOLUTE BASE_DIR "${CMAKE_CURRENT_SOURCE_DIR}")

# Устанавливаем пустое значение для RAPIDCSV, если VR отключен
set(RAPIDCSV_INCLUDE_DIRS "" CACHE PATH "RAPIDCSV include directories")

# Отключаем install для CommonLibSSE-NG, чтобы избежать проблем с export set
# Нам не нужно устанавливать CommonLibSSE-NG, только использовать его
set(CMAKE_SKIP_INSTALL_RULES TRUE)

# Загружаем MinHook (x64 instruction-relocating detour для перехвата AI-пакетов Creation Engine, journal#1050)
FetchContent_Declare(
    minhook
    GIT_REPOSITORY https://github.com/TsudaKageyu/minhook.git
    GIT_TAG        v1.3.4
    GIT_SHALLOW    TRUE
)
FetchContent_MakeAvailable(minhook)

# Подключаем CommonLibSSE NG
add_subdirectory(${CommonLibSSE_PATH} ${CMAKE_BINARY_DIR}/CommonLibSSE)

# Включаем install обратно для нашего плагина
set(CMAKE_SKIP_INSTALL_RULES FALSE)

# Исходные файлы плагина
set(SOURCES
    src/main.cpp
    src/DialogueListener.cpp
    src/SettingsManager.cpp
    src/NPCTracker.cpp
    src/AttentionController.cpp
    src/VoiceModeManager.cpp
    src/AudioDeviceManager.cpp
    src/SettingsMenu.cpp
    src/SidecarClient.cpp
    src/WitnessResolver.cpp
    src/WorldEventListener.cpp
    src/PerceptionPoller.cpp
    src/GameCommandExecutor.cpp
    src/SpatialAudioPlayer.cpp
    src/VanillaAiInterceptor.cpp
    src/NpcWatchManager.cpp
)

set(HEADERS
    src/DialogueListener.h
    src/SettingsManager.h
    src/NPCTracker.h
    src/AttentionController.h
    src/VoiceModeManager.h
    src/AudioDeviceManager.h
    src/SettingsMenu.h
    src/SidecarClient.h
    src/WitnessResolver.h
    src/WorldEventListener.h
    src/PerceptionPoller.h
    src/GameCommandExecutor.h
    src/SpatialAudioPlayer.h
    src/VanillaAiInterceptor.h
    src/NpcWatchManager.h
)

# Создаём плагин
add_library(${PROJECT_NAME} SHARED ${SOURCES} ${HEADERS})

target_link_libraries(${PROJECT_NAME}
    PRIVATE
        CommonLibSSE::CommonLibSSE
        minhook
        winhttp
        xaudio2
        winmm
        gdiplus
)

# Настройки компиляции
target_include_directories(${PROJECT_NAME}
    PRIVATE
        src
)

# Имя выходного файла (должно быть .dll)
set_target_properties(${PROJECT_NAME} PROPERTIES
    OUTPUT_NAME "${PROJECT_NAME}"
    SUFFIX ".dll"
    PREFIX ""
)

