// SPDX-License-Identifier: MIT
// The built kfc-runtime.dll in a program that imports SteamGameServer_Shutdown as the Dedicated Server does:
// KfcRuntimeInitialize, which the host calls before the mods thread exists, must already point that import at
// ShroudForge. Done later, by the mods thread's first Steam call, it met Kiln's services changing other imports on the
// same memory page (modules/transport/native/steam_close.h). Run: KFC_RUNTIME_DLL=<file> ../test-steam-close.sh.
#include <windows.h>
#include <cstdint>
#include <cstdio>

extern "C" void* __imp_SteamGameServer_Shutdown;  // the import slot itself
extern "C" __declspec(dllimport) long Standin_Closes();

int main(int argc, char** argv) {
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    if (argc < 2) return 2;
    int failures = 0;
    const auto check = [&](bool ok, const char* what) {
        std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
        failures += !ok;
    };
    void* volatile* const slot = &__imp_SteamGameServer_Shutdown;
    void* const steam = *slot;
    const HMODULE runtime = LoadLibraryA(argv[1]);
    if (!runtime) {
        std::printf("FAIL %s does not load (error %lu)\n", argv[1], GetLastError());
        return 1;
    }
    const auto initialize = reinterpret_cast<bool (*)()>(GetProcAddress(runtime, "KfcRuntimeInitialize"));
    const auto state = reinterpret_cast<int32_t (*)()>(GetProcAddress(runtime, "KfcRuntimeNetworkSteamClose"));
    check(*slot == steam, "loading the runtime changes nothing");
    initialize();  // false here: this program is not the game
    check(*slot != steam, "the runtime's initialization points the game's shutdown of Steam at ShroudForge");
    check(state && state() == 1, "the runtime says it is watched");
    reinterpret_cast<void (*)()>(*slot)();
    check(Standin_Closes() == 1, "the game's call still closes Steam, once");
    check(state && state() == 2, "the runtime says Steam is closed");
    return failures ? 1 : 0;
}
