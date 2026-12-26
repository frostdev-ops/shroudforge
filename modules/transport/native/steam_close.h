// Kiln fork (kiln/UPSTREAM-PATCHES.md): the game's shutdown of Steam ends ShroudForge's Steam calls.
//
// The game closes Steam with SteamGameServer_Shutdown (Dedicated Server) or SteamAPI_Shutdown (client) as one of its
// last shutdown steps, while ShroudForge's mods loop still runs: it ticks until the process ends. steam_api64.dll
// releases its pipe first and only at the end tells its interface accessors, so a call made in between gets a
// valid-looking interface, writes into a closed pipe and Steam ends the process ("BWrite failed", "Fatal assert;
// application exiting", exit code 1).
//
// Everything in steam_network.cpp that calls Steam holds a SteamCall. The game's own import of the shutdown functions
// points here: no further call starts, the ones inside Steam return, and only then does the game's call reach Steam. No
// lock is held while Steam runs. A game process starts Steam once, so it stays closed.
//
// The import is changed in KfcRuntimeInitialize, on the thread that starts the runtime, not by the mods thread's first
// Steam call: Kiln's own services change other imports on the same memory page while the mods thread starts, and each
// makes the page read-only again after its write. Two at once: one of them writes to a read-only page.
#pragma once
#include <windows.h>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstring>
#include <mutex>

namespace shroudforge_steam_close {
// only so that a Steam call that never returns cannot hang the game's stop
inline constexpr std::chrono::seconds k_longest_call{2};

inline std::mutex g_mutex;
inline std::condition_variable g_returned;
inline unsigned g_inside{};
inline bool g_closed{};

using Shutdown = void (__cdecl*)();
inline Shutdown g_server_shutdown{};
inline Shutdown g_client_shutdown{};

inline void stop_calls() {
    std::unique_lock lock(g_mutex);
    g_closed = true;
    g_returned.wait_for(lock, k_longest_call, [] { return g_inside == 0; });
}
inline void __cdecl close_server() { stop_calls(); g_server_shutdown(); }
inline void __cdecl close_client() { stop_calls(); g_client_shutdown(); }

// Points the exe's import of steam_api64.dll!name at `replacement`; `original` gets what was there.
inline void redirect(const char* name, Shutdown replacement, Shutdown& original) {
    auto* const base = reinterpret_cast<unsigned char*>(GetModuleHandleW(nullptr));
    const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(base);
    const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS*>(base + dos->e_lfanew);
    const auto& imports = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    if (!imports.VirtualAddress) return;
    for (auto* library = reinterpret_cast<const IMAGE_IMPORT_DESCRIPTOR*>(base + imports.VirtualAddress);
         library->Name; ++library) {
        if (_stricmp(reinterpret_cast<const char*>(base + library->Name), "steam_api64.dll") != 0 ||
            !library->OriginalFirstThunk) continue;
        const auto* names = reinterpret_cast<const IMAGE_THUNK_DATA*>(base + library->OriginalFirstThunk);
        auto* slots = reinterpret_cast<IMAGE_THUNK_DATA*>(base + library->FirstThunk);
        for (; names->u1.AddressOfData; ++names, ++slots) {
            if (IMAGE_SNAP_BY_ORDINAL(names->u1.Ordinal)) continue;
            const auto* import = reinterpret_cast<const IMAGE_IMPORT_BY_NAME*>(base + names->u1.AddressOfData);
            if (std::strcmp(reinterpret_cast<const char*>(import->Name), name) != 0) continue;
            auto* const slot = reinterpret_cast<void**>(&slots->u1.Function);
            DWORD protection{};
            if (!VirtualProtect(slot, sizeof *slot, PAGE_READWRITE, &protection)) return;
            original = reinterpret_cast<Shutdown>(*slot);
            InterlockedExchangePointer(slot, reinterpret_cast<void*>(replacement));
            VirtualProtect(slot, sizeof *slot, protection, &protection);
            return;
        }
    }
}

inline void watch_the_shutdown() {
    static std::once_flag once;
    std::call_once(once, [] {
        // the game now calls into this module: it must stay loaded to the end of the process
        HMODULE self{};
        if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                reinterpret_cast<LPCWSTR>(&close_server), &self)) return;
        redirect("SteamGameServer_Shutdown", &close_server, g_server_shutdown);
        redirect("SteamAPI_Shutdown", &close_client, g_client_shutdown);
    });
}

// 1: the game's shutdown of Steam comes here first; 2: it has come; 0: this game does not import the function, and a
// Steam call during the game's stop is as possible as in upstream's runtime.
inline std::int32_t state(bool server) {
    watch_the_shutdown();
    std::lock_guard lock(g_mutex);
    if (g_closed) return 2;
    return (server ? g_server_shutdown : g_client_shutdown) ? 1 : 0;
}

// Held around Steam calls; false once the game is closing Steam.
class SteamCall {
public:
    SteamCall() {
        watch_the_shutdown();
        std::lock_guard lock(g_mutex);
        open_ = !g_closed;
        if (open_) ++g_inside;
    }
    ~SteamCall() {
        if (!open_) return;
        std::lock_guard lock(g_mutex);
        if (--g_inside == 0 && g_closed) g_returned.notify_all();
    }
    SteamCall(const SteamCall&) = delete;
    SteamCall& operator=(const SteamCall&) = delete;
    explicit operator bool() const { return open_; }
    // for a holder that did something slow: the game may have stopped waiting for it (k_longest_call)
    static bool closing() {
        std::lock_guard lock(g_mutex);
        return g_closed;
    }

private:
    bool open_{};
};
}
