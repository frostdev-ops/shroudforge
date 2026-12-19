/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.33.18, KR-4HAR): a mod's native function, called from its Lua code
 * (call_mod_function.rs), under a structured exception guard. A fault inside the mod's DLL used to unwind through the
 * Lua runtime into the host's guard around shroudforge_update: every Lua mod stopped, and ShroudForge's log said nothing.
 * Here it ends the one call; kiln_guard_native_call.rs says which mod, DLL and offset, and turns that mod's native
 * functions off. Windows x64 only (build.rs); other targets call the function directly.
 *
 * The guard ends the call only for an exception raised in the mod's own code: its DLL, or what that called outside
 * ShroudForge (the C runtime, Windows, the game). It lets these go on to the host's guard, as before:
 *  - a fault with a frame of ShroudForge's own module between it and the guard: a host function the DLL called (log,
 *    push, fail, the camera read) or anything it reached. ShroudForge's own state is unknown then (a lock it held, a
 *    half-made value), so its update stops rather than run on with it;
 *  - a stack overflow (little stack is left to look at it with, and the guard page is gone), a corrupt heap and a
 *    fail-fast: they are the whole process's, not one mod's;
 *  - an exception that is neither an error nor a warning (informational ones another handler or a debugger takes).
 */
#include <stddef.h>
#include <stdint.h>
#include <windows.h>
#include <intrin.h>

typedef void (*sf_kiln_native_function)(void* context, const void* arguments, size_t count, void* results);
typedef int32_t (*sf_kiln_native_init)(const void* host);

/* kiln_guard_native_call.rs NativeFault */
typedef struct SfKilnNativeFault {
    uint32_t code;
    uint32_t params;
    uint64_t address;
    uint64_t info[2];
} SfKilnNativeFault;

/* The module this file is linked into: shroudforge-runtime.dll (a test binary in cargo's tests). */
extern IMAGE_DOS_HEADER __ImageBase;

/* 1: an exception with this code, raised in a mod's own code, ends the call at the guard. 0: it goes on. */
int32_t sf_kiln_guard_catches_code(uint32_t code) {
    switch (code) {
    case 0xC00000FDu: /* stack overflow */
    case 0xC0000374u: /* heap corruption */
    case 0xC0000409u: /* stack buffer overrun: a fail-fast */
    case 0xC0000602u: /* fail-fast exception */
        return 0;
    default:
        return (code >> 30) >= 2; /* severity error (3) or warning (2) */
    }
}

#if defined(_M_X64) || defined(__x86_64__)
/* Walks from the faulting frame up to the guard's own (whose return address is at `slot`). 1: a frame on the way runs
 * in ShroudForge's module, or the walk did not reach the guard. 0: none does. The system's dispatcher unwound these
 * frames just now to reach the guard, so they unwind; the caller guards the walk anyway. */
static __declspec(noinline) int32_t sf_kiln_walk_reaches_shroudforge(const CONTEXT* fault, uintptr_t slot) {
    const DWORD64 own = (DWORD64)(uintptr_t)&__ImageBase;
    CONTEXT context = *fault;
    for (int frame = 0; frame < 1024; ++frame) {
        const DWORD64 pc = context.Rip;
        DWORD64 image = 0;
        PRUNTIME_FUNCTION entry = RtlLookupFunctionEntry(pc, &image, NULL);
        if (entry) {
            PVOID data = NULL;
            DWORD64 establisher = 0;
            RtlVirtualUnwind(UNW_FLAG_NHANDLER, image, pc, entry, &context, &data, &establisher, NULL);
        } else {
            /* a leaf function, or code without unwind data: its return address is on top of the stack */
            PVOID base = NULL;
            image = RtlPcToFileHeader((PVOID)(uintptr_t)pc, &base) ? (DWORD64)(uintptr_t)base : 0;
            context.Rip = *(const DWORD64*)(uintptr_t)context.Rsp;
            context.Rsp += 8;
        }
        /* the frame just unwound returns above the guard's: it was the guard's own, and nothing before it was
         * ShroudForge's */
        if (context.Rsp > slot) return 0;
        if (image == own) return 1;
        if (!context.Rip) return 1;
    }
    return 1;
}

static int32_t sf_kiln_through_shroudforge(const CONTEXT* fault, uintptr_t slot) {
    __try {
        return sf_kiln_walk_reaches_shroudforge(fault, slot);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return 1; /* a walk that faults: not shown to be the mod's alone */
    }
}
#else
static int32_t sf_kiln_through_shroudforge(const CONTEXT* fault, uintptr_t slot) {
    (void)fault;
    (void)slot;
    return 1; /* no walk on this architecture: every exception goes on to the host's guard */
}
#endif

static int sf_kiln_fault_filter(const EXCEPTION_POINTERS* pointers, SfKilnNativeFault* fault, uintptr_t slot) {
    if (!pointers || !pointers->ExceptionRecord || !pointers->ContextRecord || !fault) return EXCEPTION_CONTINUE_SEARCH;
    const EXCEPTION_RECORD* record = pointers->ExceptionRecord;
    /* the code first: a stack overflow goes on at once, with what stack it left */
    if (!sf_kiln_guard_catches_code((uint32_t)record->ExceptionCode)) return EXCEPTION_CONTINUE_SEARCH;
    if (sf_kiln_through_shroudforge(pointers->ContextRecord, slot)) return EXCEPTION_CONTINUE_SEARCH;
    fault->code = (uint32_t)record->ExceptionCode;
    fault->params = (uint32_t)record->NumberParameters;
    fault->address = (uint64_t)(uintptr_t)record->ExceptionAddress;
    for (DWORD i = 0; i < 2 && i < record->NumberParameters; ++i)
        fault->info[i] = (uint64_t)record->ExceptionInformation[i];
    return EXCEPTION_EXECUTE_HANDLER;
}

/* 1: the function returned. 0: an exception in the mod's own code ended it, described in *fault. */
int32_t sf_kiln_guarded_native_call(sf_kiln_native_function function, void* context, const void* arguments, size_t count,
                                    void* results, SfKilnNativeFault* fault) {
    const uintptr_t slot = (uintptr_t)_AddressOfReturnAddress();
    __try {
        function(context, arguments, count, results);
        return 1;
    } __except (sf_kiln_fault_filter(GetExceptionInformation(), fault, slot)) {
        return 0;
    }
}

/* The DLL's ShroudforgeModNativeInit under the same guard. 1: it returned (*accepted holds its answer). 0: a fault. */
int32_t sf_kiln_guarded_native_init(sf_kiln_native_init init, const void* host, int32_t* accepted, SfKilnNativeFault* fault) {
    const uintptr_t slot = (uintptr_t)_AddressOfReturnAddress();
    __try {
        *accepted = init(host);
        return 1;
    } __except (sf_kiln_fault_filter(GetExceptionInformation(), fault, slot)) {
        return 0;
    }
}
