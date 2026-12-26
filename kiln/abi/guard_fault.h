/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.33.34): the faults the native runtime's own guards took
 * (kfc-runtime.dll, modules/game-runtime/native/guarded_access.h).
 *
 * The runtime reads the game's memory and calls the game's functions under guards. A fault there makes the runtime's
 * call answer "no", and the runtime goes on. This hands the host the first fault of each guarded function, once per
 * process, so that its log can say so.
 *
 * Optional export: look it up with GetProcAddress; a runtime without it (upstream ShroudForge, fork builds before
 * 0.2.0-dev.33.34) says nothing.
 *
 *  - Set size to sizeof(KfcRuntimeGuardFault), call it until it returns false. True: *fault holds one not handed out
 *    before. False: nothing new, or a size it does not know (*fault untouched).
 *  - One thread at a time (the host's loop). With nothing new it reads one number: cheap enough for every turn.
 *  - code, address, params, info: ExceptionCode, ExceptionAddress, NumberParameters and the first two words of
 *    ExceptionInformation (for an access violation: 0 read, 1 write, 8 execute; then the address).
 *  - An address inside kfc-runtime.dll is the runtime's own access to memory the game had given back, which a search
 *    through the game's memory expects. One anywhere else is a game function the runtime called.
 */
#pragma once
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct KfcRuntimeGuardFault {
    uint32_t size;
    uint32_t code;
    uint64_t address;
    uint64_t info[2];
    uint32_t params;
    char guard[124]; /* the guarded function, as "EcsImplementation::guarded_copy"; NUL-terminated, cut to fit */
} KfcRuntimeGuardFault;

#if defined(KFC_RUNTIME_BUILD)
__declspec(dllexport)
#endif
bool __cdecl KfcRuntimeNextGuardFault(KfcRuntimeGuardFault* fault);

#ifdef __cplusplus
}
#endif
