/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.33.18, KR-4HAR): a mod's native function, called from its Lua code
 * (call_mod_function.rs), under a structured exception guard. A fault inside the mod's DLL used to unwind through the
 * Lua runtime into the host's guard around shroudforge_update: every Lua mod stopped, and ShroudForge's log said nothing.
 * Here it ends the one call; kiln_guard_native_call.rs says which mod, DLL and offset, and turns that mod's native
 * functions off. Windows only (build.rs); other targets call the function directly.
 */
#include <stddef.h>
#include <stdint.h>
#include <malloc.h>
#include <windows.h>

typedef void (*sf_kiln_native_function)(void* context, const void* arguments, size_t count, void* results);

/* kiln_guard_native_call.rs NativeFault */
typedef struct SfKilnNativeFault {
    uint32_t code;
    uint32_t params;
    uint64_t address;
    uint64_t info[2];
} SfKilnNativeFault;

static int sf_kiln_fault_filter(const EXCEPTION_POINTERS* pointers, SfKilnNativeFault* fault) {
    if (pointers && pointers->ExceptionRecord && fault) {
        const EXCEPTION_RECORD* record = pointers->ExceptionRecord;
        fault->code = (uint32_t)record->ExceptionCode;
        fault->params = (uint32_t)record->NumberParameters;
        fault->address = (uint64_t)(uintptr_t)record->ExceptionAddress;
        for (DWORD i = 0; i < 2 && i < record->NumberParameters; ++i)
            fault->info[i] = (uint64_t)record->ExceptionInformation[i];
    }
    return EXCEPTION_EXECUTE_HANDLER;
}

/* 1: the function returned. 0: it ended in an exception, described in *fault. */
int32_t sf_kiln_guarded_native_call(sf_kiln_native_function function, void* context, const void* arguments, size_t count,
                                    void* results, SfKilnNativeFault* fault) {
    __try {
        function(context, arguments, count, results);
        return 1;
    } __except (sf_kiln_fault_filter(GetExceptionInformation(), fault)) {
        /* a stack overflow took the guard page: put it back, so a later overflow is caught again */
        if (fault->code == (uint32_t)EXCEPTION_STACK_OVERFLOW) _resetstkoflw();
        return 0;
    }
}

typedef int32_t (*sf_kiln_native_init)(const void* host);

/* The DLL's ShroudforgeModNativeInit under the same guard. 1: it returned (*accepted holds its answer). 0: a fault. */
int32_t sf_kiln_guarded_native_init(sf_kiln_native_init init, const void* host, int32_t* accepted, SfKilnNativeFault* fault) {
    __try {
        *accepted = init(host);
        return 1;
    } __except (sf_kiln_fault_filter(GetExceptionInformation(), fault)) {
        if (fault->code == (uint32_t)EXCEPTION_STACK_OVERFLOW) _resetstkoflw();
        return 0;
    }
}
