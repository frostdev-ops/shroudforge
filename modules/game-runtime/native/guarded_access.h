#pragma once
// Kiln fork (0.2.0-dev.33.34): the memory accesses that run under the runtime's __try blocks.
//
// clang-cl, which builds this runtime for Kiln, protects only the CALLS written in a __try. A memcpy, a dereference or
// an Interlocked operation is not a call but an instruction: it gets no handler, and a __try that holds nothing else is
// left out of the DLL entirely. Its fault then goes to whoever guards the whole runtime, and every ShroudForge mod
// stops (KR-RDEN: 0xC0000005 in the registry search, which reads memory other threads free). Upstream builds with
// Microsoft's compiler, which covers these instructions.
//
// Rule for this runtime: a __try holds calls only, to functions that are not inlined. These are the calls for plain
// memory. The function with the __try is not inlined either, so that kiln/check-guards.py can look it up in the built
// DLL; add a new one to the list there.
//
// Not /EHa instead: with it catch (...) takes hardware faults in some functions and not in others (clang 19 and 23).
#include <windows.h>
#include <cstddef>
#include <cstring>

namespace KilnGuarded {
// A __try body that lives in its caller's own file is called through this, a pointer the compiler cannot follow.
// Called by name, the compiler may move a static function's reads into the caller, in front of the guard: clang 23 did
// so with the engine hook's first read (the handler is there, the read is not under it).
template<class Function>
Function* unseen(Function* function) noexcept {
    Function* volatile pointer = function;
    return pointer;
}

__declspec(noinline) inline void copy(void* to, const void* from, std::size_t size) noexcept {
    std::memcpy(to, from, size);
}

// A copy of a size known when compiled: the moves themselves, not a memcpy call.
template<std::size_t Size>
__declspec(noinline) void copy_fixed(void* to, const void* from) noexcept {
    std::memcpy(to, from, Size);
}

__declspec(noinline) inline bool equal(const void* left, const void* right, std::size_t size) noexcept {
    return std::memcmp(left, right, size) == 0;
}

// Reads one value and drops it: does the address answer?
template<class T>
__declspec(noinline) void probe(const T* at) noexcept {
    (void)*static_cast<const volatile T*>(at);
}

template<class T>
__declspec(noinline) void store(T* at, T value) noexcept {
    *at = value;
}

__declspec(noinline) inline LONG compare_exchange(volatile LONG* at, LONG desired, LONG expected) noexcept {
    return InterlockedCompareExchange(at, desired, expected);
}

__declspec(noinline) inline void decrement(volatile LONG* at) noexcept { InterlockedDecrement(at); }

__declspec(noinline) inline void exchange(volatile LONG* at, LONG value) noexcept { InterlockedExchange(at, value); }
}
