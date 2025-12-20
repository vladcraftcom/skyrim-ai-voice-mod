cmake_minimum_required(VERSION 3.20)
project(SkyrimAIVoiceMod VERSION 1.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Загружаем spdlog через FetchContent (требуется для CommonLibSSE-NG)
include(FetchContent)
FetchContent_Declare(
    spdlog
    GIT_REPOSITORY https://github.com/gabime/spdlog.git
    GIT_TAG        v1.14.1
    GIT_SHALLOW    TRUE
)
FetchContent_MakeAvailable(spdlog)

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

# Путь к CommonLibSSE NG (нужно будет указать при конфигурации)
# Пример: cmake -DCommonLibSSE_PATH="C:/path/to/CommonLibSSE-NG" ..
if(NOT DEFINED CommonLibSSE_PATH)
    message(FATAL_ERROR "CommonLibSSE_PATH не указан. Используйте: cmake -DCommonLibSSE_PATH=<путь> ..")
endif()

# Устанавливаем пустое значение для RAPIDCSV, если VR отключен
set(RAPIDCSV_INCLUDE_DIRS "" CACHE PATH "RAPIDCSV include directories")

# Отключаем install для CommonLibSSE-NG, чтобы избежать проблем с export set
# Нам не нужно устанавливать CommonLibSSE-NG, только использовать его
set(CMAKE_SKIP_INSTALL_RULES TRUE)

# Подключаем CommonLibSSE NG
add_subdirectory(${CommonLibSSE_PATH} ${CMAKE_BINARY_DIR}/CommonLibSSE)

# Включаем install обратно для нашего плагина
set(CMAKE_SKIP_INSTALL_RULES FALSE)

# Исходные файлы плагина
set(SOURCES
    src/main.cpp
    src/DialogueListener.cpp
)

set(HEADERS
    src/DialogueListener.h
)

# Создаём плагин
add_library(${PROJECT_NAME} SHARED ${SOURCES} ${HEADERS})

target_link_libraries(${PROJECT_NAME}
    PRIVATE
        CommonLibSSE::CommonLibSSE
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

