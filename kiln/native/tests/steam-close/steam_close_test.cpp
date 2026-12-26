// SPDX-License-Identifier: MIT
// The game closes Steam while ShroudForge's threads still run: no Steam call may be inside Steam at that moment or start
// after it (modules/transport/native/steam_close.h). This program is the game: it imports the two shutdown functions as
// the game does, calls steam_network.cpp from several threads and closes Steam in the middle. The role comes from the
// exe's name, as in the runtime: enshrouded_server.exe or enshrouded.exe. "stuck": one Steam call that does not return
// in time must not hang the stop. Run: ../test-steam-close.sh.
#include "abi/runtime_api.h"
#include <windows.h>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#define STANDIN_IMPORT extern "C" __declspec(dllimport)
STANDIN_IMPORT void SteamAPI_Shutdown();
STANDIN_IMPORT void SteamGameServer_Shutdown();
STANDIN_IMPORT void Standin_Delays(long call_ms, long close_ms);
STANDIN_IMPORT void Standin_StickNextCall(long ms);
STANDIN_IMPORT long Standin_Calls();
STANDIN_IMPORT long Standin_Late();
STANDIN_IMPORT long Standin_Cut();
STANDIN_IMPORT long Standin_Inside();
STANDIN_IMPORT bool Standin_Dispatch(uint64_t peer);

namespace {
constexpr uint64_t k_peer = 76561190000000001ull;
int g_failures;

void check(bool ok, const char* what, long value) {
    std::printf("%s %s (%ld)\n", ok ? "ok  " : "FAIL", what, value);
    if (!ok) ++g_failures;
}

bool is_server() {
    wchar_t path[MAX_PATH]{};
    GetModuleFileNameW(nullptr, path, MAX_PATH);
    return std::wstring(path).ends_with(L"enshrouded_server.exe");
}

// the game's own shutdown of Steam, through the game's own import
void close_like_the_game() {
    if (is_server()) SteamGameServer_Shutdown();
    else SteamAPI_Shutdown();
}

void use_messages(uint64_t& id) {
    unsigned char payload[64]{};
    uint64_t peer{};
    size_t actual{};
    uint32_t reliable{};
    KfcRuntimeNetworkStatus(&id);
    KfcRuntimeNetworkSend(k_peer, payload, sizeof payload, 7, 1);
    KfcRuntimeNetworkReceive(7, payload, sizeof payload, &peer, &actual, &reliable);
    KfcRuntimeNetworkAccept(k_peer);
}

int stuck_call() {
    uint64_t id{};
    KfcRuntimeNetworkStatus(&id);
    Standin_Delays(0, 10);
    Standin_StickNextCall(6000);
    std::thread stuck([&] { KfcRuntimeNetworkAccept(k_peer); });
    while (!Standin_Inside()) Sleep(1);
    const auto began = std::chrono::steady_clock::now();
    close_like_the_game();
    const auto took = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - began);
    check(took.count() < 4000, "a Steam call that does not return: the game still closes Steam (ms)",
          static_cast<long>(took.count()));
    stuck.join();
    return g_failures ? 1 : 0;
}
}

int main(int argc, char** argv) {
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    if (argc > 1 && std::strcmp(argv[1], "stuck") == 0) return stuck_call();
    std::printf("-- %s\n", is_server() ? "Dedicated Server" : "client");
    Standin_Delays(1, 100);  // a call takes 1 ms, closing Steam 100 ms
    std::atomic<bool> stop{};
    std::vector<std::thread> threads;
    // the runtime's mods thread: the network service (one caller, as in the runtime)
    threads.emplace_back([&] {
        while (!stop) {
            KfcRuntimeNetworkServiceTick(nullptr, 0, 0);
            Sleep(1);
        }
    });
    // Lua mods' calls
    for (int i = 0; i < 3; ++i) threads.emplace_back([&] {
        uint64_t id{};
        while (!stop) use_messages(id);
    });
    // Steam's callback pump (the session request ShroudForge registered)
    threads.emplace_back([&] {
        while (!stop) {
            Standin_Dispatch(k_peer);
            Sleep(1);
        }
    });
    for (int i = 0; i < 5000 && Standin_Calls() < 500; ++i) Sleep(1);
    check(Standin_Calls() >= 500, "before the close ShroudForge calls Steam", Standin_Calls());

    close_like_the_game();
    const long at_return = Standin_Calls();
    Sleep(200);  // the threads go on, as the host's loop does until the process ends
    stop = true;
    for (auto& thread : threads) thread.join();

    check(Standin_Cut() == 0, "no call was inside Steam when the game closed it", Standin_Cut());
    check(Standin_Late() == 0, "no call reached Steam while or after it closed", Standin_Late());
    check(Standin_Calls() == at_return, "none after the game's shutdown returned", Standin_Calls() - at_return);
    uint64_t id{};
    unsigned char payload[8]{};
    uint64_t peer{};
    size_t actual{};
    uint32_t reliable{};
    check(KfcRuntimeNetworkStatus(&id) == 0, "closed: the status says unavailable", 0);
    check(KfcRuntimeNetworkSend(k_peer, payload, sizeof payload, 7, 1) == -1, "closed: a send answers unavailable", -1);
    check(KfcRuntimeNetworkAccept(k_peer) == -1, "closed: an accept answers unavailable", -1);
    check(KfcRuntimeNetworkReceive(7, payload, sizeof payload, &peer, &actual, &reliable) == 0,
          "closed: a receive answers no message", 0);
    KfcRuntimeNetworkServiceTick(nullptr, 0, 0);
    KfcRuntimeNetworkServiceShutdown();
    check(Standin_Late() == 0, "closed: the runtime's own shutdown calls nothing either", Standin_Late());
    return g_failures ? 1 : 0;
}
