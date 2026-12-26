// SPDX-License-Identifier: MIT
// A game build that does not import Steam's shutdown functions: ShroudForge says that it does not watch the shutdown,
// and everything else is as in upstream's runtime (modules/transport/native/steam_close.h). Run: ../test-steam-close.sh.
#include "abi/runtime_api.h"
#include <windows.h>
#include <cstdio>

extern "C" __declspec(dllimport) long Standin_Calls();

int main() {
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    int failures = 0;
    const auto check = [&](bool ok, const char* what) {
        std::printf("%s %s\n", ok ? "ok  " : "FAIL", what);
        failures += !ok;
    };
    const auto state = reinterpret_cast<int32_t (*)()>(
        GetProcAddress(GetModuleHandleW(nullptr), "KfcRuntimeNetworkSteamClose"));
    const auto steam_shutdown = reinterpret_cast<void (*)()>(
        GetProcAddress(GetModuleHandleW(L"steam_api64.dll"), "SteamGameServer_Shutdown"));
    check(state && state() == 0, "no import: the runtime says the shutdown is not watched");
    uint64_t id{};
    check(KfcRuntimeNetworkStatus(&id) != 0 && Standin_Calls() > 0, "no import: the network works");
    steam_shutdown();
    check(state && state() == 0, "no import: the runtime does not notice the shutdown");
    KfcRuntimeNetworkServiceTick(nullptr, 0, 0);
    KfcRuntimeNetworkServiceShutdown();
    check(true, "no import: tick and shutdown return");
    return failures ? 1 : 0;
}
