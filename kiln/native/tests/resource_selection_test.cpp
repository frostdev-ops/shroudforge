// Kiln layer (MIT): the real resource profile selection must not hold its resource-state lock across catalog I/O,
// discovery, layout parsing or owner configuration. Host stand-ins replace only the Windows/memory edges.
#include "loaded-resources/loaded_resource_state.h"
#include "profiles/read_installed_profiles.h"
#include <cstdio>
#include <thread>

std::uint64_t selection_test_now{};
namespace {
int checks{}, failures{}, scans{};
bool have_profile{}, owner_ok = true;
void check(bool ok, const char* what) {
    ++checks;
    if (!ok) { ++failures; std::printf("FAIL: %s\n", what); }
}
void state_is_free(const char* operation) {
    bool free{};
    std::thread reader([&] {
        free = ResourceImplementation::state_mutex.try_lock();
        if (free) ResourceImplementation::state_mutex.unlock();
    });
    reader.join();
    check(free, operation);
}
}
namespace KfcRuntimeCompatibility {
InstalledProfiles ReadInstalledProfiles(const std::filesystem::path&, const std::string&,
                                       const nlohmann::json& image, const char*, bool) {
    ++scans;
    state_is_free("catalog scan/discovery leaves state_mutex available");
    InstalledProfiles result;
    result.discovery = {{"state", "unresolved"}, {"reason", "image-equivalence-not-established"}};
    if (have_profile)
        result.profiles.push_back({{"schemaVersion", 2}, {"id", "test"}, {"target", "enshrouded.exe"},
            {"kfcFormat", 4}, {"image", image},
            {"provenance", {{"status", "read-validated"}, {"resourceReadValidated", true}}}});
    return result;
}
}
namespace ResourceImplementation {
Layout parse_layout(const json&) {
    state_is_free("layout parsing leaves state_mutex available");
    return {"test", {}};
}
}
namespace EngineContext {
void Shutdown() {}
bool Configure(const nlohmann::json&, std::string& error) {
    state_is_free("owner configuration leaves state_mutex available");
    if (!owner_ok) error = "test refusal";
    return owner_ok;
}
}
int main() {
    check(!ResourceRuntime::Initialize(), "no exact profile stays unavailable");
    check(!ResourceRuntime::ProfileLoaded(), "failed selection publishes no layout");
    check(nlohmann::json::parse(ResourceRuntime::Status())["retry"]["state"] == "live-proof", "live proof retry recorded");
    selection_test_now = 2000;
    have_profile = true;
    ResourceRuntime::Tick();
    check(scans == 2, "one due retry");
    check(ResourceRuntime::ProfileLoaded(), "retry publishes the exact profile");
    ResourceRuntime::Tick();
    check(scans == 2, "loaded profile never selects again");
    ResourceRuntime::Shutdown();
    check(!ResourceRuntime::ProfileLoaded(), "shutdown clears the layout");
    owner_ok = false;
    check(!ResourceRuntime::Initialize(), "owner refusal keeps the profile unavailable");
    check(nlohmann::json::parse(ResourceRuntime::Status())["reason"] == "engine-owner-profile-error:test refusal", "owner reason retained");
    ResourceRuntime::Shutdown();
    std::printf("%d checks, %d failed\n", checks, failures);
    return failures ? 1 : 0;
}
