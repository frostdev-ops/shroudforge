// SPDX-License-Identifier: MIT
// Kiln layer: hands the host the faults the runtime's guards took (../abi/guard_fault.h).
#include "guarded_access.h"
#include "../abi/guard_fault.h"
#include <iterator>

static_assert(sizeof(KfcRuntimeGuardFault) == 160);

extern "C" bool __cdecl KfcRuntimeNextGuardFault(KfcRuntimeGuardFault* fault) {
    static std::uint32_t handed_out{};
    static bool given[std::size(KilnGuarded::fault_notes)]{};
    if (!fault || fault->size != sizeof(*fault) ||
        KilnGuarded::faults_noted.load(std::memory_order_acquire) == handed_out) return false;
    for (std::size_t i = 0; i < std::size(given); ++i) {
        const auto& note = KilnGuarded::fault_notes[i];
        if (given[i] || !note.filled.load(std::memory_order_acquire)) continue;
        given[i] = true;
        ++handed_out;
        *fault = {sizeof(*fault), note.code, note.address, {note.info[0], note.info[1]}, note.params, {}};
        const char* name = note.guard.load(std::memory_order_relaxed);
        for (std::size_t at = 0; at + 1 < sizeof(fault->guard) && name[at]; ++at) fault->guard[at] = name[at];
        return true;
    }
    return false;
}
