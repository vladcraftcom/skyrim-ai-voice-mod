cmake_minimum_required(VERSION 3.20)
project(living_world_game_adapter_sdk LANGUAGES CXX)

add_library(living_world_sdk INTERFACE)
target_include_directories(living_world_sdk INTERFACE
    ${CMAKE_CURRENT_SOURCE_DIR}/include
)
target_compile_features(living_world_sdk INTERFACE cxx_std_20)
