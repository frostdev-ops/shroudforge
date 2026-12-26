# Kiln layer (MIT): the game closes Steam while ShroudForge runs (../test-steam-close.sh). The real
# modules/transport/native/steam_network.cpp in a test program that imports the stand-in steam_api64.dll.
# -DSTEAM_NETWORK=<file> builds another version of that file (a "before" run).
cmake_minimum_required(VERSION 3.24)
project(shroudforge_kiln_steam_close LANGUAGES CXX)

set(_root "${CMAKE_CURRENT_SOURCE_DIR}/../../../..")
set(STEAM_NETWORK "${_root}/modules/transport/native/steam_network.cpp" CACHE FILEPATH "the file under test")

add_library(standin SHARED standin_steam_api.cpp)
set_target_properties(standin PROPERTIES OUTPUT_NAME steam_api64)

add_executable(steam-close-test steam_close_test.cpp "${STEAM_NETWORK}")
target_include_directories(steam-close-test PRIVATE "${_root}/modules/game-runtime/native")
target_compile_definitions(steam-close-test PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(steam-close-test PRIVATE standin)

# a game build that does not import the shutdown functions
add_executable(no-import-test no_import_test.cpp "${STEAM_NETWORK}")
target_include_directories(no-import-test PRIVATE "${_root}/modules/game-runtime/native")
target_compile_definitions(no-import-test PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(no-import-test PRIVATE standin)

# loads a built kfc-runtime.dll
add_executable(runtime-start-test runtime_start_test.cpp)
target_link_libraries(runtime-start-test PRIVATE standin)

foreach(_target standin steam-close-test no-import-test runtime-start-test)
    target_compile_features(${_target} PRIVATE cxx_std_20)
    target_compile_options(${_target} PRIVATE /EHsc /W3)
    set_property(TARGET ${_target} PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded")
    set_target_properties(${_target} PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
endforeach()
