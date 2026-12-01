#pragma once
#include <filesystem>
#include <string>
#include <vector>
#include <nlohmann/json.hpp>

namespace KfcRuntimeCompatibility {
struct InstalledProfiles {
    std::filesystem::path directory;
    std::string requested_id;
    std::string generated_profile_id;
    std::vector<nlohmann::json> profiles;
    std::vector<std::string> errors;
    nlohmann::json discovery = {{"enabled", false}, {"state", "disabled"}};
};

// Both native profile classes use the loader's existing runtime path. Reading
// this catalog neither selects a profile nor authorizes engine access.
// Kiln fork (sf-guard): with a complete image identity (sha256 and kfcFormat) the
// read of the same process, target and image is kept while the catalog is
// unchanged (profiles/installed_profiles_memo.h), so discovery runs once per start
// for both profile classes. fresh_discovery reads and discovers again regardless.
InstalledProfiles ReadInstalledProfiles(const std::filesystem::path& process_path,
                                       const std::string& target,
                                       const nlohmann::json& image = nlohmann::json{},
                                       const char* caller = "runtime-profile-reader",
                                       bool fresh_discovery = false);
}
