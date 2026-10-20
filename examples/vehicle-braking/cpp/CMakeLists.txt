# Builds defiance_example_vehicle_braking_cpp.dll for x64 Windows with MSVC and
# puts the manifest beside it.
#
#     cmake -S . -B build -A x64
#     cmake --build build --config Release
cmake_minimum_required(VERSION 3.20)
project(defiance_example_vehicle_braking_cpp LANGUAGES CXX)

if(NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "Build this plugin with MSVC for x64 (cmake -A x64).")
endif()

# The static runtime (/MT): the plugin needs no Visual C++ redistributable.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

add_library(defiance_example_vehicle_braking_cpp SHARED src/plugin.cpp)
# A scaffolded plugin has its own include/defiance.hpp; the example reads the SDK's.
target_include_directories(defiance_example_vehicle_braking_cpp PRIVATE
    ${CMAKE_CURRENT_SOURCE_DIR}/../../../crates/api/include)
target_compile_features(defiance_example_vehicle_braking_cpp PRIVATE cxx_std_17)
target_compile_options(defiance_example_vehicle_braking_cpp PRIVATE /W4 /WX /permissive- /EHsc)

add_custom_command(TARGET defiance_example_vehicle_braking_cpp POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${CMAKE_CURRENT_SOURCE_DIR}/defiance_example_vehicle_braking_cpp.plugin.json
        $<TARGET_FILE_DIR:defiance_example_vehicle_braking_cpp>/defiance_example_vehicle_braking_cpp.plugin.json)
