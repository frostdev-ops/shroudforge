/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.33.18, KR-4HAR): what the running runtime's update was doing, for
 * the host's report after a failed turn (shroudforge-runtime.dll).
 *
 * Optional export: look it up with GetProcAddress; a runtime without it (upstream ShroudForge, fork builds before
 * 0.2.0-dev.33.18) says nothing, and the host reports the failure without a step.
 *
 *  - Call it on the thread that called shroudforge_update (the step is that thread's), after a turn failed: a fault the
 *    host's guard caught, or shroudforge_update returning false. Outside an update it is "" (0).
 *  - out: UTF-8, NUL-terminated, cut to size at a character boundary; may be NULL (size 0). Returns the step's full
 *    length in bytes. The step is a short name: "native DLL loads", "network health", "remote UI", "configuration refresh",
 *    "status publication", "network transport", "UI actions", "loaded resource indexes", "mod <id>: on_update", ...
 *  - With this export, shroudforge_update also writes one error line to ShroudForge's log ("[runtime] Runtime update
 *    stopped on a Rust panic in <step>: <message> at <file:line:column>") before it returns false.
 *  - The same build ends a fault inside a mod's own native code (a native function its Lua code calls) at that call:
 *    the mod's native functions go off for the session with an error line naming the mod, the exception and the
 *    DLL+offset, and the other mods run on (modules/mod-runtime/native_bridge/kiln_guard_native_call.rs). A fault in
 *    ShroudForge's own code, a stack overflow, a corrupt heap or a fail-fast still reaches the host's guard.
 */
#pragma once
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

size_t shroudforge_kiln_update_step(char* out, size_t size);

#ifdef __cplusplus
}
#endif
