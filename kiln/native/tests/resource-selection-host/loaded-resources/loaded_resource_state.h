#pragma once
// Host stand-ins for the memory/Windows edges of initialize_resource_access.cpp. The selection and locking code
// itself is compiled unchanged; no game image or engine operation is used.
#include <cstdint>
#include <cstring>
#include <mutex>
#include <stdexcept>
#include <string>
#include <nlohmann/json.hpp>
#ifndef __cdecl
#define __cdecl
#endif
inline unsigned GetModuleFileNameW(void*, wchar_t* out, unsigned) { out[0] = L'x'; out[1] = 0; return 1; }
extern std::uint64_t selection_test_now;
inline std::uint64_t GetTickCount64() { return selection_test_now; }
namespace KfcRuntimeCompatibility::EnshroudedClient { inline unsigned kfc_format = 4; }
namespace EngineContext {
struct Owners {};
struct ResourceLifeGuard {
    bool TryAcquire(std::uintptr_t, std::uintptr_t) { return false; }
    bool Validate(Owners&) { return false; }
};
void Shutdown();
bool Configure(const nlohmann::json&, std::string&);
inline bool ResourceWriteConfigured() { return false; }
}
namespace ResourceRuntime {
bool Initialize();
void Tick();
void Shutdown();
bool ProfileLoaded();
bool CanWrite();
std::string Status();
}
namespace ResourceImplementation {
using nlohmann::json;
inline std::string image_target = "enshrouded.exe", image_sha256(64, 'a'), attribute_calculation_model;
inline unsigned image_timestamp = 1, image_size = 4096;
struct Layout { std::string profile_id; struct { bool enabled{}; } item_map; };
struct View {
    std::uintptr_t service{}, reader{};
    unsigned bucket_count{}, key_count{}, chunk_count{};
};
extern std::mutex state_mutex;
Layout parse_layout(const json&);
inline bool resolve_view(const Layout&, View&, std::string* = nullptr, const EngineContext::Owners* = nullptr) { return false; }
inline bool registry_is_bound(const Layout&, const View&) { return false; }
inline bool same_view(const View&, const View&) { return false; }
}
