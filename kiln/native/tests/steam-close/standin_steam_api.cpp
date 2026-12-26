// SPDX-License-Identifier: MIT
// Test only: a stand-in steam_api64.dll for steam_close_test.cpp. It answers what
// modules/transport/native/steam_network.cpp asks for, and notes every call that would write to Steam's pipe while or
// after the game closes Steam: in the real library such a call can end the process ("BWrite failed").
#include <windows.h>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>

#define STANDIN_API extern "C" __declspec(dllexport)

namespace {
std::atomic<bool> g_closing{false};
std::atomic<long> g_inside{0}, g_calls{0}, g_late{0}, g_cut{0}, g_closes{0};
std::atomic<long> g_call_ms{0}, g_close_ms{0}, g_stuck_ms{0};
std::atomic<void*> g_callback{nullptr};
int g_interface;

struct PipeCall {
    PipeCall() {
        g_inside.fetch_add(1);
        g_calls.fetch_add(1);
        if (g_closing.load()) g_late.fetch_add(1);  // began while or after Steam closed
        if (const long stuck = g_stuck_ms.exchange(0)) Sleep(static_cast<DWORD>(stuck));
        else if (const long wait = g_call_ms.load()) Sleep(static_cast<DWORD>(wait));
    }
    ~PipeCall() { g_inside.fetch_sub(1); }
};

void close_steam() {
    g_closes.fetch_add(1);
    g_closing.store(true);
    g_cut.fetch_add(g_inside.load());  // still inside when the pipe goes
    Sleep(static_cast<DWORD>(g_close_ms.load()));
}
}

// The test's controls.
STANDIN_API void Standin_Delays(long call_ms, long close_ms) { g_call_ms = call_ms; g_close_ms = close_ms; }
STANDIN_API void Standin_StickNextCall(long ms) { g_stuck_ms = ms; }
STANDIN_API long Standin_Calls() { return g_calls; }
STANDIN_API long Standin_Late() { return g_late; }
STANDIN_API long Standin_Cut() { return g_cut; }
STANDIN_API long Standin_Inside() { return g_inside; }
STANDIN_API long Standin_Closes() { return g_closes; }

// Steam's callback pump: one session request for `peer`, to the registered CCallbackBase (MSVC vtable: Run(void*) is
// slot 1).
STANDIN_API bool Standin_Dispatch(uint64_t peer) {
    void* callback = g_callback.load();
    if (!callback) return false;
    struct { int32_t type, size; uint64_t steam_id; uint8_t rest[120]; } identity{16, 8, peer, {}};
    using Run = void (*)(void*, void*);
    (*reinterpret_cast<Run**>(callback))[1](callback, &identity);
    return true;
}

// The handle and the flat accessors read the library's own memory, and keep answering while Steam closes, as the real
// ones do: the handle stays set and an accessor keeps its interface until the shutdown has finished. There is no accessor
// for the sockets interface version ShroudForge asks (v012), as in the game's library: it looks that one up through
// SteamInternal_FindOrCreate*Interface on every call.
STANDIN_API int32_t SteamAPI_GetHSteamUser() { return 1; }
STANDIN_API int32_t SteamGameServer_GetHSteamUser() { return 1; }
STANDIN_API void* SteamAPI_SteamNetworkingMessages_SteamAPI_v002() { return &g_interface; }
STANDIN_API void* SteamAPI_SteamGameServerNetworkingMessages_SteamAPI_v002() { return &g_interface; }
STANDIN_API void* SteamInternal_FindOrCreateUserInterface(int32_t, const char*) { PipeCall call; return &g_interface; }
STANDIN_API void* SteamInternal_FindOrCreateGameServerInterface(int32_t, const char*) { PipeCall call; return &g_interface; }

STANDIN_API int32_t SteamAPI_ISteamNetworkingMessages_SendMessageToUser(void*, const void*, const void*, uint32_t,
                                                                        int32_t, int32_t) {
    PipeCall call;
    return 1;
}
STANDIN_API int32_t SteamAPI_ISteamNetworkingMessages_ReceiveMessagesOnChannel(void*, int32_t, void**, int32_t) {
    PipeCall call;
    return 0;
}
STANDIN_API bool SteamAPI_ISteamNetworkingMessages_AcceptSessionWithUser(void*, const void*) {
    PipeCall call;
    return true;
}
STANDIN_API void SteamAPI_SteamNetworkingMessage_t_Release(void*) {}
STANDIN_API bool SteamAPI_ISteamNetworkingSockets_GetIdentity(void*, void* identity) {
    PipeCall call;
    const int32_t head[2]{16, 8};
    const uint64_t id = 76561190000000002ull;
    std::memcpy(identity, head, sizeof head);
    std::memcpy(static_cast<char*>(identity) + sizeof head, &id, sizeof id);
    return true;
}
STANDIN_API void SteamAPI_RegisterCallback(void* callback, int32_t) { g_callback = callback; }
STANDIN_API void SteamAPI_UnregisterCallback(void*) { g_callback = nullptr; }

STANDIN_API void SteamGameServer_Shutdown() { close_steam(); }
STANDIN_API void SteamAPI_Shutdown() { close_steam(); }
