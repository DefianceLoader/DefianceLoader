# Builds {{crate}}.dll for x64 Windows with MSVC and puts the manifest beside it.
#
#     cmake -S . -B build -A x64
#     cmake --build build --config Release
cmake_minimum_required(VERSION 3.20)
project({{crate}} LANGUAGES CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "Build this plugin with MSVC for x64 (cmake -A x64).")
endif()

# The static runtime (/MT): the plugin needs no Visual C++ redistributable.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

add_library({{crate}} SHARED src/plugin.cpp)
target_include_directories({{crate}} PRIVATE include)
target_compile_features({{crate}} PRIVATE cxx_std_17)
target_compile_options({{crate}} PRIVATE /W4 /WX /permissive- /EHsc)
set_target_properties({{crate}} PROPERTIES OUTPUT_NAME {{crate}})

add_custom_command(TARGET {{crate}} POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${CMAKE_CURRENT_SOURCE_DIR}/{{crate}}.plugin.json
        $<TARGET_FILE_DIR:{{crate}}>/{{crate}}.plugin.json)
