/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.33.18, KR-4HAR), tests only (native_bridge_tests.rs): a catch-all
 * guard around `body`, as the host's guard around shroudforge_update is, to see that an exception went past the guard
 * of a mod's native call (kiln_guarded_call.c). ShroudForge's own code never calls this, so the linker leaves this object
 * out of shroudforge-runtime.dll.
 */
#include <stdint.h>
#include <windows.h>

/* 1: body returned. 0: an exception went past every guard inside it; *code is its code. */
int32_t sf_kiln_test_outer_guard(void (*body)(void*), void* data, uint32_t* code) {
    __try {
        body(data);
        return 1;
    } __except (*code = (uint32_t)GetExceptionCode(), EXCEPTION_EXECUTE_HANDLER) {
        return 0;
    }
}
