// Kiln layer (MIT): how often the native runtime selects a profile for one game image (sf-guard, Kiln 0.2.0-dev.32.8).
// Portable, no game and no Windows calls: the start path's two catalog readers share one discovery
// (profiles/installed_profiles_memo.h) and the update loop selects again only when that can change
// (loaded-resources/resource_profile_retry.h).
//   kiln/native/tests/test-profile-retry.sh            (host compiler, ASan/UBSan)
//   cmake --build <dir> --target kfc-runtime-test-profile-retry   (clang-cl, the runtime's own flags)
#include "loaded-resources/resource_profile_retry.h"
#include "profiles/installed_profiles_memo.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>

namespace {
int failures{};
int checks{};
void check(bool condition, const char* what, int line) {
    ++checks;
    if (condition) return;
    ++failures;
    std::printf("FAIL line %d: %s\n", line, what);
}
#define CHECK(condition) check((condition), #condition, __LINE__)

namespace fs = std::filesystem;
using KfcRuntimeCompatibility::InstalledProfiles;
using KfcRuntimeCompatibility::InstalledProfilesMemo;
using KfcRuntimeCompatibility::ProfileCatalogFingerprint;
using ResourceImplementation::ClassifyFailedSelection;
using ResourceImplementation::ProfileRetry;
using ResourceImplementation::ProfileRetryPolicy;
using ResourceImplementation::RetryDecision;

void write(const fs::path& file, const std::string& text) {
    fs::create_directories(file.parent_path());
    std::ofstream(file, std::ios::binary | std::ios::trunc) << text;
}

// What one catalog read costs here: a counter instead of the scan, the executable hash and discovery.
struct Catalog {
    fs::path config, directory;
    int scans{};
    InstalledProfiles scan() {
        ++scans;
        InstalledProfiles result;
        result.directory = directory;
        result.discovery = {{"enabled", true}, {"state", "unresolved"}, {"reason", "exact-baseline-executable-not-cached"}};
        return result;
    }
};

// The runtime's update loop for `minutes` (one tick every 16 ms, as kiln-shroudforge's worker runs it) while no profile
// is loaded: every selection the policy asks for reads the catalog through the memo, as ResourceRuntime::Tick does.
int run_ticks(ProfileRetryPolicy& policy, InstalledProfilesMemo& memo, Catalog& catalog, const std::string& key,
              std::uint64_t& now, unsigned minutes, ProfileRetry result, int* fingerprints = nullptr) {
    int selections{};
    for (const auto end = now + minutes * 60000ull; now < end; now += 16) {
        const auto decision = policy.Due(now, [&] {
            if (fingerprints) ++*fingerprints;
            return ProfileCatalogFingerprint(catalog.config, catalog.directory);
        });
        if (decision == RetryDecision::wait) continue;
        ++selections;
        memo.Read(key, catalog.config, decision == RetryDecision::select_live_proof, [&] { return catalog.scan(); });
        policy.Failed(result, ProfileCatalogFingerprint(catalog.config, catalog.directory), now);
    }
    return selections;
}
}  // namespace

int main() {
    const auto root = fs::temp_directory_path() /
        ("kiln-sf-profile-retry-" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()));
    Catalog catalog{root / "shroudforge" / "config" / "modloader-config.json", root / "shroudforge" / "runtime" / "profiles"};
    write(catalog.config, R"({"modules":{"gameProfileDiscovery":{"enabled":true}}})");
    write(catalog.directory / "enshrouded" / "client" / "27054636.json", R"({"id":"enshrouded-client-27054636"})");

    // ---- the catalog's identity: what a catalog read would parse, by path, size and time ----
    const auto base = ProfileCatalogFingerprint(catalog.config, catalog.directory);
    CHECK(!base.empty());
    CHECK(ProfileCatalogFingerprint(catalog.config, catalog.directory) == base);
    // discovery's own beta output, the native-mod adapter catalog and other files are no catalog input
    write(catalog.directory / "enshrouded" / "client" / "beta_enshrouded-client-1.json", "{}");
    write(catalog.directory / "mod-profiles" / "adapter.json", "{}");
    write(catalog.directory / "README.md", "profiles");
    CHECK(ProfileCatalogFingerprint(catalog.config, catalog.directory) == base);
    write(catalog.directory / "enshrouded" / "client" / "27054636.json", R"({"id":"enshrouded-client-27054636","x":1})");
    const auto edited = ProfileCatalogFingerprint(catalog.config, catalog.directory);
    CHECK(edited != base);
    write(catalog.directory / "enshrouded" / "client" / "27063612.json", R"({"id":"enshrouded-client-27063612"})");
    const auto added = ProfileCatalogFingerprint(catalog.config, catalog.directory);
    CHECK(added != edited);
    write(catalog.config, R"({"paths":{"runtime":"other"}})");
    const auto configured = ProfileCatalogFingerprint(catalog.config, catalog.directory);
    CHECK(configured != added);
    CHECK(ProfileCatalogFingerprint(catalog.config, root / "missing") != configured);
    CHECK(ProfileCatalogFingerprint(catalog.config, root / "missing") == ProfileCatalogFingerprint(catalog.config, root / "missing"));

    // ---- which results can change without a catalog change ----
    CHECK(ClassifyFailedSelection("unresolved", "image-equivalence-not-established") == ProfileRetry::live_proof);
    for (const auto* reason : {"exact-baseline-executable-not-cached", "no-normal-same-target-kfc-baseline",
                               "latest-normal-baseline-ambiguous", "automatic-execution-profile-approval-not-supported",
                               "baseline-resource-read-contract-unavailable", "normal-exact-profile-ambiguous"})
        CHECK(ClassifyFailedSelection("unresolved", reason) == ProfileRetry::final);
    for (const auto* state : {"baseline-cached", "disabled", "error", "failed", "image-identity-unavailable", ""})
        CHECK(ClassifyFailedSelection(state, "image-equivalence-not-established") == ProfileRetry::final);

    // ---- a start on a game build with no profile: discovery runs once, then never again in 10 minutes ----
    {
        InstalledProfilesMemo memo;
        ProfileRetryPolicy policy;
        catalog.scans = 0;
        const std::string key = "enshrouded.exe sha256 of a build with no profile";
        std::uint64_t now = 1000;
        // KfcRuntimeInitialize: the execution profile's reader, then the resource runtime's, for the same image
        bool reused{};
        memo.Read(key, catalog.config, false, [&] { return catalog.scan(); }, &reused);
        CHECK(!reused);
        const auto second = memo.Read(key, catalog.config, false, [&] { return catalog.scan(); }, &reused);
        CHECK(reused);
        CHECK(second.discovery.value("reason", std::string{}) == "exact-baseline-executable-not-cached");
        CHECK(catalog.scans == 1);
        policy.Failed(ClassifyFailedSelection("unresolved", "exact-baseline-executable-not-cached"),
                      ProfileCatalogFingerprint(catalog.config, catalog.directory), now);
        CHECK(policy.State() == ProfileRetry::final);
        int fingerprints{};
        const int selections = run_ticks(policy, memo, catalog, key, now, 10, ProfileRetry::final, &fingerprints);
        std::printf("no profile, 10 minutes of ticks: %d selection(s) after the start, %d discovery run(s) in all, %d catalog look(s)\n",
                    selections, catalog.scans, fingerprints);
        CHECK(selections == 0);
        CHECK(catalog.scans == 1);
        CHECK(fingerprints <= 10 * 60000 / static_cast<int>(ProfileRetryPolicy::catalog_check_ms) + 1);

        // a profile added to the catalog during the session (an update): selected once, not again
        write(catalog.directory / "enshrouded" / "client" / "27070000.json", R"({"id":"enshrouded-client-27070000"})");
        CHECK(run_ticks(policy, memo, catalog, key, now, 1, ProfileRetry::final) == 1);
        CHECK(catalog.scans == 2);
        CHECK(run_ticks(policy, memo, catalog, key, now, 5, ProfileRetry::final) == 0);
        CHECK(catalog.scans == 2);
        // a catalog that keeps changing selects a bounded number of times per session
        int changing{};
        for (int i = 0; i < 20; ++i) {
            write(catalog.directory / "enshrouded" / "client" / ("churn-" + std::to_string(i) + ".json"), "{}");
            changing += run_ticks(policy, memo, catalog, key, now, 1, ProfileRetry::final);
        }
        CHECK(changing == static_cast<int>(ProfileRetryPolicy::maximum_catalog_selections) - 1);
        CHECK(policy.CatalogSelections() == ProfileRetryPolicy::maximum_catalog_selections);
    }

    // ---- an incomplete static rebase: the live layout proof is retried, fresh, with growing delays, a bounded number of times ----
    {
        InstalledProfilesMemo memo;
        ProfileRetryPolicy policy;
        catalog.scans = 0;
        const std::string key = "enshrouded.exe sha256 of a build whose static rebase is incomplete";
        std::uint64_t now = 5000;
        memo.Read(key, catalog.config, false, [&] { return catalog.scan(); });
        policy.Failed(ProfileRetry::live_proof, ProfileCatalogFingerprint(catalog.config, catalog.directory), now);
        CHECK(policy.State() == ProfileRetry::live_proof);
        CHECK(policy.Due(now + 1, [&] { return ProfileCatalogFingerprint(catalog.config, catalog.directory); }) == RetryDecision::wait);
        const int retries = run_ticks(policy, memo, catalog, key, now, 60, ProfileRetry::live_proof);
        std::printf("incomplete static rebase, 60 minutes of ticks: %d live proof retr%s\n", retries, retries == 1 ? "y" : "ies");
        CHECK(retries == static_cast<int>(ProfileRetryPolicy::maximum_live_attempts));
        CHECK(catalog.scans == 1 + retries);  // each retry is fresh: the live proof runs again
        CHECK(policy.State() == ProfileRetry::exhausted);
        CHECK(run_ticks(policy, memo, catalog, key, now, 30, ProfileRetry::live_proof) == 0);
        // the proof completing (a profile loads) ends the retries
        ProfileRetryPolicy completes;
        completes.Failed(ProfileRetry::live_proof, ProfileCatalogFingerprint(catalog.config, catalog.directory), 0);
        CHECK(completes.Due(ProfileRetryPolicy::first_live_delay_ms, [&] { return std::string{}; }) == RetryDecision::select_live_proof);
        completes.Loaded();
        CHECK(completes.State() == ProfileRetry::none);
        // a retry whose result became final (the catalog changed meanwhile) stops retrying
        ProfileRetryPolicy turns_final;
        turns_final.Failed(ProfileRetry::live_proof, base, 0);
        CHECK(turns_final.Due(ProfileRetryPolicy::first_live_delay_ms, [&] { return base; }) == RetryDecision::select_live_proof);
        turns_final.Failed(ProfileRetry::final, base, ProfileRetryPolicy::first_live_delay_ms);
        CHECK(turns_final.State() == ProfileRetry::final);
        CHECK(turns_final.Due(ProfileRetryPolicy::first_live_delay_ms * 100, [&] { return base; }) == RetryDecision::wait);
    }

    // ---- nothing recorded yet (a selection that never reported): selects, at most once every catalog_check_ms ----
    {
        ProfileRetryPolicy fresh;
        const auto never = [] { return std::string("unused"); };
        CHECK(fresh.Due(0, never) == RetryDecision::select);
        CHECK(fresh.Due(16, never) == RetryDecision::wait);
        CHECK(fresh.Due(ProfileRetryPolicy::catalog_check_ms - 1, never) == RetryDecision::wait);
        CHECK(fresh.Due(ProfileRetryPolicy::catalog_check_ms, never) == RetryDecision::select);
    }

    // ---- the memo: a different image, an explicit fresh read and a changed catalog read again ----
    {
        InstalledProfilesMemo memo;
        catalog.scans = 0;
        memo.Read("image-a", catalog.config, false, [&] { return catalog.scan(); });
        memo.Read("image-b", catalog.config, false, [&] { return catalog.scan(); });
        CHECK(catalog.scans == 2);
        memo.Read("image-b", catalog.config, true, [&] { return catalog.scan(); });
        CHECK(catalog.scans == 3);
        write(catalog.config, R"({"modules":{"gameProfileDiscovery":{"enabled":false}}})");
        memo.Read("image-b", catalog.config, false, [&] { return catalog.scan(); });
        CHECK(catalog.scans == 4);
        memo.Read("image-b", catalog.config, false, [&] { return catalog.scan(); });
        CHECK(catalog.scans == 4);
    }

    std::error_code ignored;
    fs::remove_all(root, ignored);
    std::printf("%d checks, %d failed\n", checks, failures);
    return failures ? 1 : 0;
}
