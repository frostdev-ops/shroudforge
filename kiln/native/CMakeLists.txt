# Kiln layer (MIT; frostdev-ops/shroudforge branch `kiln`): builds ShroudForge's native runtime kfc-runtime.dll from
# the untouched upstream tree with clang-cl/lld-link (cross from Linux, ../cmake/clang-cl-xwin.cmake).
#   cmake -S kiln/native -B <dir> -G Ninja -DCMAKE_TOOLCHAIN_FILE=kiln/cmake/clang-cl-xwin.cmake -DCMAKE_BUILD_TYPE=Release
#   cmake --build <dir> --target kfc-runtime-dll        -> <dir>/bin/kfc-runtime.dll
cmake_minimum_required(VERSION 3.24)
project(shroudforge_kiln_native LANGUAGES C CXX)

add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../../modules/game-runtime/native" upstream-native)

# llvm-rc refuses the quoted resource names upstream's generated license script uses ("ZYDIS_LICENSE" RCDATA ...;
# MSVC's rc.exe accepts them). Rewrite that generated file after upstream wrote it, instead of patching upstream.
set(_kiln_rc "${CMAKE_BINARY_DIR}/upstream-native/generated/runtime_licenses.rc")
if(EXISTS "${_kiln_rc}")
    file(READ "${_kiln_rc}" _kiln_rc_text)
    string(REGEX REPLACE "\"([A-Z_]+)\" RCDATA" "\\1 RCDATA" _kiln_rc_text "${_kiln_rc_text}")
    file(WRITE "${_kiln_rc}" "${_kiln_rc_text}")
endif()

# kfc-runtime.dll (Kiln 0.2.0-dev.33.18, upstream 1.8.5). Upstream links the native runtime into ShroudForge's one entry
# DLL, dbghelp.dll (modules/entrypoints/windows-bootstrap): `kfc-runtime` is an OBJECT library there, compiled with
# KFC_RUNTIME_DEF_EXPORTS so that a generated .def exports its functions instead of __declspec(dllexport). Kiln ships
# the native runtime as its own DLL beside shroudforge-runtime.dll (kiln-shroudforge.dll loads both by full path), so
# the objects are compiled with KFC_RUNTIME_BUILD alone (abi/runtime_api.h: every KFC_RUNTIME_API function is
# __declspec(dllexport), as up to 1.8.4, KfcRuntimeSetHost included) and linked into kfc-runtime.dll here.
get_target_property(_kiln_definitions kfc-runtime COMPILE_DEFINITIONS)
list(REMOVE_ITEM _kiln_definitions KFC_RUNTIME_DEF_EXPORTS)
set_property(TARGET kfc-runtime PROPERTY COMPILE_DEFINITIONS "${_kiln_definitions}")
# guard_fault.cpp: Kiln's own export beside upstream's (../abi/guard_fault.h, 0.2.0-dev.33.34)
add_library(kfc-runtime-dll SHARED $<TARGET_OBJECTS:kfc-runtime> guard_fault.cpp)
target_include_directories(kfc-runtime-dll PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../../modules/game-runtime/native")
target_compile_features(kfc-runtime-dll PRIVATE cxx_std_20)
target_compile_definitions(kfc-runtime-dll PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(kfc-runtime-dll PRIVATE bcrypt Zydis shroudforge-game-profile-discovery)
set_property(TARGET kfc-runtime-dll PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(kfc-runtime-dll PROPERTIES OUTPUT_NAME kfc-runtime RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
foreach(_kiln_configuration DEBUG RELEASE RELWITHDEBINFO MINSIZEREL)
    set_target_properties(kfc-runtime-dll PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY_${_kiln_configuration} "${CMAKE_BINARY_DIR}/bin")
endforeach()

# Kiln's standalone cross build must not expose absolute build/source paths or wall-clock PE timestamps.
get_filename_component(_kiln_root "${CMAKE_CURRENT_SOURCE_DIR}/../.." ABSOLUTE)
target_compile_options(kfc-runtime PRIVATE "/clang:-ffile-prefix-map=${_kiln_root}=/shroudforge"
    "/clang:-ffile-prefix-map=${CMAKE_BINARY_DIR}=/build/shroudforge")
target_link_options(kfc-runtime-dll PRIVATE /Brepro /pdbaltpath:%_PDB%)
# The names of the DLL's functions, for kiln/check-guards.py (not shipped; the DLL is the same with or without it).
target_link_options(kfc-runtime-dll PRIVATE "/map:${CMAKE_BINARY_DIR}/bin/kfc-runtime.map")

# The runtime's guards over memory that is not there (guarded_access.h; 0.2.0-dev.33.34), linked from the runtime's own
# objects. Wine or Windows, no game:
#   cmake --build <dir> --target kfc-runtime-test-guards && wine <dir>/bin/kfc-runtime-test-guards.exe
add_executable(kfc-runtime-test-guards EXCLUDE_FROM_ALL tests/guard_test.cpp guard_fault.cpp
    $<TARGET_OBJECTS:kfc-runtime>)
target_include_directories(kfc-runtime-test-guards PRIVATE $<TARGET_PROPERTY:kfc-runtime,INCLUDE_DIRECTORIES>)
target_compile_features(kfc-runtime-test-guards PRIVATE cxx_std_20)
target_compile_definitions(kfc-runtime-test-guards PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(kfc-runtime-test-guards PRIVATE bcrypt Zydis shroudforge-game-profile-discovery)
set_property(TARGET kfc-runtime-test-guards PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(kfc-runtime-test-guards PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
target_link_options(kfc-runtime-test-guards PRIVATE "/map:${CMAKE_BINARY_DIR}/bin/kfc-runtime-test-guards.map")
if(MSVC)
    target_compile_options(kfc-runtime-test-guards PRIVATE /EHsc)
endif()

# Host interface of the engine-hook installer (abi/runtime_host.h): a Wine test with a stand-in game and a fake host.
#   cmake --build <dir> --target kfc-runtime-test-engine-hooks && wine <dir>/bin/kfc-runtime-test-engine-hooks.exe
set(_kiln_native "${CMAKE_CURRENT_SOURCE_DIR}/../../modules/game-runtime/native")
add_executable(kfc-runtime-test-engine-hooks EXCLUDE_FROM_ALL
    tests/engine_hooks_host_test.cpp
    "${_kiln_native}/engine-hooks/install_engine_hooks.cpp"
    "${_kiln_native}/engine-hooks/scan_executable_signature.cpp"
    "${_kiln_native}/engine-hooks/allocate_near_code.cpp"
    "${_kiln_native}/engine-hooks/write_executable_bytes.cpp")
target_include_directories(kfc-runtime-test-engine-hooks PRIVATE "${_kiln_native}" "${_kiln_native}/ecs"
    "${_kiln_native}/engine-context" "${_kiln_native}/json/single_include")
target_compile_features(kfc-runtime-test-engine-hooks PRIVATE cxx_std_20)
target_compile_definitions(kfc-runtime-test-engine-hooks PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
set_property(TARGET kfc-runtime-test-engine-hooks PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(kfc-runtime-test-engine-hooks PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# The host's own code changes (abi/runtime_host.h code_changes, code-inventory/kiln_host_code.h) through the real
# original-code reader, against this exe's own code and its file (Kiln 0.2.0-dev.32.19). Windows only: each case runs in
# a process of its own (the file is compared once per process); the portable half is tests/test-host-code.sh.
#   cmake --build <dir> --target kfc-runtime-test-host-code && <dir>/bin/kfc-runtime-test-host-code.exe
add_executable(kfc-runtime-test-host-code EXCLUDE_FROM_ALL tests/host_code_graph_test.cpp)
target_include_directories(kfc-runtime-test-host-code PRIVATE "${_kiln_native}" "${_kiln_native}/json/single_include")
target_compile_features(kfc-runtime-test-host-code PRIVATE cxx_std_20)
target_compile_definitions(kfc-runtime-test-host-code PRIVATE KFC_RUNTIME_BUILD WIN32_LEAN_AND_MEAN NOMINMAX)
target_link_libraries(kfc-runtime-test-host-code PRIVATE Zydis)
set_property(TARGET kfc-runtime-test-host-code PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(kfc-runtime-test-host-code PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# Upstream's native mutation contract test compiles the voxel writer, which asks the host voxel writer first (Kiln fork,
# 0.2.0-dev.31.18), without the engine-hook installer: give it the installer's answers without a host.
#   cmake --build <dir> --target kfc-runtime-test-native-mutation-contract
target_sources(kfc-runtime-test-native-mutation-contract PRIVATE tests/no_host_voxel_writer.cpp)

# Host key feed of shroudforge-runtime.dll (../abi/input_host.h): loads a built DLL and calls every export.
#   cmake --build <dir> --target shroudforge-runtime-test-input-host
#   wine <dir>/bin/shroudforge-runtime-test-input-host.exe <OUT>/shroudforge/shroudforge-runtime.dll
add_executable(shroudforge-runtime-test-input-host EXCLUDE_FROM_ALL tests/input_host_smoke_test.c)
set_property(TARGET shroudforge-runtime-test-input-host PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(shroudforge-runtime-test-input-host PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# How often the native runtime selects a profile for one game image (sf-guard): the start path's shared catalog read
# (profiles/installed_profiles_memo.h) and the update loop's retry policy (loaded-resources/resource_profile_retry.h).
# Portable; also kiln/native/tests/test-profile-retry.sh on the host.
#   cmake --build <dir> --target kfc-runtime-test-profile-retry
add_executable(kfc-runtime-test-profile-retry EXCLUDE_FROM_ALL tests/profile_retry_test.cpp)
target_include_directories(kfc-runtime-test-profile-retry PRIVATE "${_kiln_native}" "${_kiln_native}/json/single_include")
target_compile_features(kfc-runtime-test-profile-retry PRIVATE cxx_std_20)
target_compile_definitions(kfc-runtime-test-profile-retry PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX)
set_property(TARGET kfc-runtime-test-profile-retry PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
set_target_properties(kfc-runtime-test-profile-retry PROPERTIES RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
if(MSVC)
    target_compile_options(kfc-runtime-test-profile-retry PRIVATE /W4 /EHsc)
endif()
