#include "loaded-resources/loaded_resource_state.h"
#include "loaded-resources/resource_profile_retry.h"
#include "loaded-resources/select_resource_profile.h"
#include "profiles/installed_profiles_memo.h"
#include "profiles/read_installed_profiles.h"

using namespace ResourceImplementation;

namespace ResourceImplementation {
std::mutex state_mutex;

Layout active_layout;

bool profile_loaded{};

bool owns_attribute_model{};

std::string profile_status{"not-initialized"};

json profile_selection = json::object();

// Protected by state_mutex. Literal pointers avoid allocation while the
// original lifetime guard is held. An uncertain operation disables every mod's
// subsequent writes until the resource runtime is explicitly reinitialized.
const char* scalar_write_fault{};

void clear_owned_attribute_model(){
    if (owns_attribute_model && attribute_calculation_model == "attribute-command-v1") attribute_calculation_model.clear();
    owns_attribute_model = false;
}

// Serialize selections and shutdown, not resource readers. Catalog I/O, discovery and parsing never hold state_mutex.
// Retry policy publication is protected by state_mutex; its paths are private to selection_mutex.
std::mutex selection_mutex;
ProfileRetryPolicy retry_policy;
std::filesystem::path retry_config_file, retry_catalog_directory;

void publish_attribute_model(const json& exact_profile){
    const auto model = exact_profile.value("attributeCalculationModel", std::string{});
    const auto& provenance = exact_profile.at("provenance");
    const auto evidence = provenance.find("attributeCalculationEvidence");
    if (model != "attribute-command-v1" || evidence == provenance.end() ||
        !evidence->is_string() || evidence->get_ref<const std::string&>().empty()) return;
    attribute_calculation_model = model;
    owns_attribute_model = true;
}

}

namespace {
// What one selection saw, for the retry policy: the discovery result and the catalog it read.
struct SelectionSeen {
    std::string discovery_state, discovery_reason;
    std::filesystem::path config_file, catalog_directory;
    Layout layout;
    json profile, diagnostics = json::object();
    std::string status = "no-exact-resource-read-profile";
};

bool select_profile_data(bool fresh_discovery, SelectionSeen& seen);

// Caller holds selection_mutex. Only reset/publication holds the resource-state lock.
bool select_profile(bool fresh_discovery) {
    {
        std::scoped_lock lock(state_mutex);
        clear_owned_attribute_model();
        EngineContext::Shutdown();
        profile_loaded = false;
        active_layout = {};
        scalar_write_fault = nullptr;
        profile_status = "no-exact-resource-read-profile";
        profile_selection = json::object();
    }
    SelectionSeen seen;
    const auto record = [&seen](bool loaded) {
        const auto fingerprint = loaded ? std::string{} :
            KfcRuntimeCompatibility::ProfileCatalogFingerprint(seen.config_file, seen.catalog_directory);
        std::scoped_lock lock(state_mutex);
        profile_status = std::move(seen.status);
        profile_selection = std::move(seen.diagnostics);
        if (loaded) {
            publish_attribute_model(seen.profile);
            active_layout = std::move(seen.layout);
            profile_loaded = true;
            retry_policy.Loaded();
            return;
        }
        retry_config_file = seen.config_file;
        retry_catalog_directory = seen.catalog_directory;
        retry_policy.Failed(ClassifyFailedSelection(seen.discovery_state, seen.discovery_reason), fingerprint, GetTickCount64());
    };
    bool loaded{};
    try {
        loaded = select_profile_data(fresh_discovery, seen);
    } catch (...) {
        record(false);  // final: an exception is not retried on every tick either
        throw;
    }
    record(loaded);
    return loaded;
}

bool select_profile_data(bool fresh_discovery, SelectionSeen& seen) {
    seen.diagnostics = {{"kfcFormat", KfcRuntimeCompatibility::EnshroudedClient::kfc_format}};
    try {
        wchar_t process_path[32768]{};
        if (!GetModuleFileNameW(nullptr, process_path, 32768))
            throw std::runtime_error("process-image-path-unavailable");
        seen.config_file = KfcRuntimeCompatibility::LoaderConfigPath(process_path);
        const auto installed = KfcRuntimeCompatibility::ReadInstalledProfiles(process_path, image_target,
            {{"sha256", image_sha256}, {"timestamp", image_timestamp}, {"size", image_size},
             {"kfcFormat", KfcRuntimeCompatibility::EnshroudedClient::kfc_format}},
            "resource-profile-selection", fresh_discovery);
        seen.catalog_directory = installed.directory;
        if (installed.discovery.is_object()) {
            const auto state = installed.discovery.find("state");
            const auto reason = installed.discovery.find("reason");
            if (state != installed.discovery.end() && state->is_string()) seen.discovery_state = state->get<std::string>();
            if (reason != installed.discovery.end() && reason->is_string()) seen.discovery_reason = reason->get<std::string>();
        }
        const json image{{"target", image_target}, {"sha256", image_sha256},
            {"timestamp", image_timestamp}, {"size", image_size}};
        auto selection = select_resource_profile(image,
            KfcRuntimeCompatibility::EnshroudedClient::kfc_format, installed.profiles);
        seen.diagnostics = std::move(selection.diagnostics);
        const auto directory = installed.directory.u8string();
        seen.diagnostics["directory"] = std::string(directory.begin(), directory.end());
        seen.diagnostics["discovery"] = installed.discovery;
        if (!installed.errors.empty()) seen.diagnostics["catalogErrors"] = installed.errors;
        if (!selection.error.empty()) {
            seen.status = selection.error;
            return false;
        }
        seen.profile = std::move(selection.profile);
        seen.layout = parse_layout(seen.profile);
    } catch (const std::exception& error) {
        seen.status = std::string("resource-profile-error:") + error.what();
        return false;
    }
    std::string owner_error;
    if (!EngineContext::Configure(seen.profile, owner_error)) {
        seen.status = "engine-owner-profile-error:" + owner_error;
        return false;
    }
    seen.status = seen.layout.profile_id + ":exact-image-resource-service";
    return true;
}
}

namespace ResourceRuntime {
bool Initialize() {
    std::scoped_lock selection_lock(selection_mutex);
    return select_profile(false);
}

void Tick() {
    if (ProfileLoaded()) return;
    // A concurrent selection/shutdown owns the attempt. Never queue another selection behind it on the tick thread.
    std::unique_lock selection_lock(selection_mutex, std::try_to_lock);
    if (!selection_lock || ProfileLoaded()) return;
    const auto now = GetTickCount64();
    bool check_catalog;
    {
        std::scoped_lock lock(state_mutex);
        check_catalog = retry_policy.NeedsCatalogCheck(now);
    }
    const auto fingerprint = check_catalog ?
        KfcRuntimeCompatibility::ProfileCatalogFingerprint(retry_config_file, retry_catalog_directory) : std::string{};
    RetryDecision decision;
    {
        std::scoped_lock lock(state_mutex);
        decision = retry_policy.Due(now, [&] { return fingerprint; });
    }
    if (decision != RetryDecision::wait) select_profile(decision == RetryDecision::select_live_proof);
}

void Shutdown() {
    std::scoped_lock selection_lock(selection_mutex);
    std::scoped_lock lock(state_mutex);
    clear_owned_attribute_model();
    EngineContext::Shutdown();
    profile_loaded = false;
    active_layout = {};
    scalar_write_fault = nullptr;
    profile_status = "shutdown";
    profile_selection = json::object();
    retry_policy = {};
}

bool ProfileLoaded() {
    std::scoped_lock lock(state_mutex);
    return profile_loaded;
}

bool Ready() {
    Layout layout;
    {
        std::scoped_lock lock(state_mutex);
        if (!profile_loaded) return false;
        layout = active_layout;
    }
    View view{};
    return resolve_view(layout, view) && registry_is_bound(layout, view);
}

bool CanWrite() {
    std::scoped_lock lock(state_mutex);
    if (!profile_loaded || scalar_write_fault || !EngineContext::ResourceWriteConfigured()) return false;
    View before{}, after{};
    if (!resolve_view(active_layout, before) || !registry_is_bound(active_layout, before)) return false;
    EngineContext::ResourceLifeGuard lifetime;
    EngineContext::Owners owners;
    return lifetime.TryAcquire(before.service, before.reader) && lifetime.Validate(owners) &&
        resolve_view(active_layout, after, nullptr, &owners) && same_view(before, after) &&
        registry_is_bound(active_layout, after);
}

std::string Status() {
    Layout layout;
    std::string detail;
    json selection;
    const char* write_fault{};
    {
        std::scoped_lock lock(state_mutex);
        detail = profile_status;
        selection = profile_selection;
        write_fault = scalar_write_fault;
        if (!profile_loaded) {
            // Kiln fork (sf-guard): whether this result is final for the session (resource_profile_retry.h).
            const auto retry = retry_policy.State();
            return json({{"available", false}, {"profile", detail}, {"reason", detail},
                {"final", retry == ProfileRetry::final || retry == ProfileRetry::exhausted},
                {"retry", {{"state", ProfileRetryName(retry)}, {"liveProofAttempts", retry_policy.LiveAttempts()},
                    {"catalogSelections", retry_policy.CatalogSelections()}}},
                {"mode", "resource-service"}, {"profileSelection", std::move(selection)},
                {"resourceWritesConfigured", false}, {"resourceWrites", false}}).dump();
        }
        layout = active_layout;
    }
    View view{};
    std::string reason;
    const bool available = resolve_view(layout, view, &reason) && registry_is_bound(layout, view);
    if (!available && reason.empty()) reason = "item-registry-resource-handle-mismatch";
    const bool writes_configured = EngineContext::ResourceWriteConfigured();
    const bool writes_available = writes_configured && CanWrite();
    return json({{"available", available}, {"profile", detail},
        {"profileId", layout.profile_id}, {"profileSelection", std::move(selection)},
        {"mode", "resource-service"}, {"reason", available ? "ready" : reason},
        {"bucketCount", view.bucket_count}, {"resourceIndexCount", view.key_count},
        {"chunkCount", view.chunk_count}, {"resourceEngineCalls", false},
        {"itemRegistryResolverConfigured", layout.item_map.enabled},
        {"itemRegistryResolverScope", "resource-service-owner-registry"},
        {"resourceWrites", writes_available}, {"resourceWritesConfigured", writes_configured},
        {"resourceWriteFault", write_fault != nullptr},
        {"resourceWriteReason", write_fault ? write_fault :
            (writes_available ? "ready" : (writes_configured ? "resource-write-gate-unavailable" : "not-configured"))},
        {"resourceWritePolicy", "atomic-naturally-aligned-private-bulk-scalar"},
        // Keep the original preferred-width field for existing status readers.
        // The supported-width list is authoritative for the expanded writer.
        {"resourceWriteWidth", 4}, {"resourceWriteWidths", {1, 2, 4, 8}},
        {"resourceWriteTransactions", false},
        {"resourceHooksInstalled", false}}).dump();
}
}

extern "C" bool __cdecl KfcRuntimeResourceReady() {
    try { return ResourceRuntime::Ready(); } catch (...) { return false; }
}

extern "C" bool __cdecl KfcRuntimeResourceCanWrite() {
    try { return ResourceRuntime::CanWrite(); } catch (...) { return false; }
}

extern "C" std::size_t __cdecl KfcRuntimeResourceStatus(char* buffer, std::size_t capacity) {
    try {
        const auto text = ResourceRuntime::Status();
        const auto required = text.size() + 1;
        if (buffer && capacity >= required) std::memcpy(buffer, text.c_str(), required);
        return required;
    } catch (...) {
        constexpr char error[] = "{\"available\":false,\"reason\":\"resource-status-exception\"}";
        if (buffer && capacity >= sizeof(error)) std::memcpy(buffer, error, sizeof(error));
        return sizeof(error);
    }
}
