#pragma once
// Kiln fork (sf-guard, Kiln 0.2.0-dev.32.8): when the update loop may select a resource profile again.
//
// Upstream (1.7.8, "improve dynamic discovery") runs ResourceRuntime::Initialize again every two seconds for as long as
// no profile is loaded. The retry exists for one case: discovery's static rebase of a new build left fields unresolved
// and its read-only live layout proof needs engine registries that only exist after the game's entry point. Every other
// failure (no profile for this exact image, no cached baseline, no or an ambiguous normal baseline, discovery switched
// off, a profile error) cannot change without new catalog data, yet each retry read the catalog, read and hashed the
// executable and wrote diagnostics under the resource lock, for the whole session (Kiln 0.2.0-dev.32.6: every client of
// a build without a profile hung at start).
//
// This policy makes such a result final for the session: the loop only looks at the catalog's identity (file sizes
// and times, profiles/installed_profiles_memo.h) every catalog_check_ms and selects again when it changed, at most
// maximum_catalog_selections times. The live layout proof is retried, each time with a fresh discovery, after growing
// delays (first_live_delay_ms doubling up to maximum_live_delay_ms), at most maximum_live_attempts times; then the
// result is final too ("exhausted").
//
// Portable (no Windows calls): kiln/native/tests/profile_retry_test.cpp checks it on any host.
#include <algorithm>
#include <cstdint>
#include <string>
#include <utility>

namespace ResourceImplementation {

enum class ProfileRetry : std::uint8_t {
    none,        // nothing selected yet, or a profile is loaded
    final,       // this image's result holds for the session; only a catalog change selects again
    live_proof,  // the static rebase is incomplete: the live layout proof may complete it later
    exhausted,   // the live layout proof retries are used up; final as above
};

inline const char* ProfileRetryName(ProfileRetry retry) {
    switch (retry) {
        case ProfileRetry::final: return "final";
        case ProfileRetry::live_proof: return "live-proof";
        case ProfileRetry::exhausted: return "exhausted";
        default: return "none";
    }
}

// What a failed selection's discovery result allows (InstalledProfiles::discovery "state" and "reason"). Only an
// incomplete static rebase whose live layout proof failed can change without new catalog data.
inline ProfileRetry ClassifyFailedSelection(const std::string& discovery_state, const std::string& discovery_reason) {
    return discovery_state == "unresolved" && discovery_reason == "image-equivalence-not-established"
        ? ProfileRetry::live_proof : ProfileRetry::final;
}

enum class RetryDecision : std::uint8_t {
    wait,               // nothing to do on this tick
    select,             // select again (the catalog changed, or nothing was selected yet)
    select_live_proof,  // select again with a fresh discovery, for the live layout proof
};

class ProfileRetryPolicy {
public:
    static constexpr std::uint64_t catalog_check_ms = 2000;
    static constexpr unsigned maximum_catalog_selections = 3;
    static constexpr std::uint64_t first_live_delay_ms = 2000;
    static constexpr std::uint64_t maximum_live_delay_ms = 60000;
    static constexpr unsigned maximum_live_attempts = 10;

    // A selection failed at now_ms with `result`; `catalog` is the catalog identity it saw.
    void Failed(ProfileRetry result, std::string catalog, std::uint64_t now_ms) {
        catalog_ = std::move(catalog);
        if (result == ProfileRetry::live_proof && live_attempts_ >= maximum_live_attempts) result = ProfileRetry::exhausted;
        state_ = result == ProfileRetry::none ? ProfileRetry::final : result;
        next_ms_ = now_ms + (state_ == ProfileRetry::live_proof ? live_delay() : catalog_check_ms);
    }

    void Loaded() { state_ = ProfileRetry::none; next_ms_ = 0; }

    // The update loop's decision at now_ms. `catalog` returns the catalog identity now; it is called only when a look
    // at the catalog is due (at most once every catalog_check_ms, never while a live proof retry waits).
    template <class Catalog>
    RetryDecision Due(std::uint64_t now_ms, Catalog&& catalog) {
        if (now_ms < next_ms_) return RetryDecision::wait;
        if (state_ == ProfileRetry::none) {  // nothing recorded yet: select, but never more often than upstream did
            next_ms_ = now_ms + catalog_check_ms;
            return RetryDecision::select;
        }
        if (state_ == ProfileRetry::live_proof) {
            ++live_attempts_;
            next_ms_ = now_ms + live_delay();
            return RetryDecision::select_live_proof;
        }
        next_ms_ = now_ms + catalog_check_ms;
        if (catalog_selections_ >= maximum_catalog_selections || catalog() == catalog_) return RetryDecision::wait;
        ++catalog_selections_;
        return RetryDecision::select;
    }

    // Lets the caller stat the catalog without holding a resource/status lock. Selectors are serialized separately.
    bool NeedsCatalogCheck(std::uint64_t now_ms) const {
        return now_ms >= next_ms_ && (state_ == ProfileRetry::final || state_ == ProfileRetry::exhausted) &&
            catalog_selections_ < maximum_catalog_selections;
    }

    ProfileRetry State() const { return state_; }
    unsigned LiveAttempts() const { return live_attempts_; }
    unsigned CatalogSelections() const { return catalog_selections_; }

private:
    std::uint64_t live_delay() const {
        const unsigned shift = (std::min)(live_attempts_, 16u);
        return (std::min)(first_live_delay_ms << shift, maximum_live_delay_ms);
    }

    ProfileRetry state_ = ProfileRetry::none;
    std::string catalog_;
    unsigned live_attempts_{}, catalog_selections_{};
    std::uint64_t next_ms_{};
};
}
