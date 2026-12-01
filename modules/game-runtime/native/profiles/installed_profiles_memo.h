#pragma once
// Kiln fork (sf-guard, Kiln 0.2.0-dev.32.8): one catalog read and discovery per start for the same image.
//
// KfcRuntimeInitialize reads the installed catalog twice for one image: the execution profile's selection
// (EcsRuntime::Initialize) and then the resource runtime's. Each read ran game-profile discovery in full: it reads and
// hashes the executable (and an exact profile's cached baseline), and may write diagnostics. The memo keeps the last
// read for the same process, target and image identity while the catalog is unchanged, so the second reader gets the
// first one's result. A catalog that changed (a profile file, the loader configuration) is read again, and a caller
// that needs discovery to run again (the live layout proof retry) asks for a fresh read.
//
// Portable (no Windows calls): kiln/native/tests/profile_retry_test.cpp checks it on any host.
#include "profiles/read_installed_profiles.h"
#include <algorithm>
#include <chrono>
#include <filesystem>
#include <mutex>
#include <string>
#include <system_error>
#include <vector>

namespace KfcRuntimeCompatibility {

// The loader configuration a catalog read follows (paths.runtime, discovery switch, manual profile id).
inline std::filesystem::path LoaderConfigPath(const std::filesystem::path& process_path) {
    return process_path.parent_path() / "shroudforge" / "config" / "modloader-config.json";
}

// The catalog's identity without parsing it: the loader configuration and every file a catalog read would parse
// (*.json below the profile directory, outside mod-profiles folders, without a beta_ file name), each by relative path,
// size and last-write time. Discovery's own beta output never changes it. Never throws.
inline std::string ProfileCatalogFingerprint(const std::filesystem::path& config_file,
                                             const std::filesystem::path& profile_directory) noexcept {
    try {
        const auto stamp = [](const std::filesystem::path& file, std::error_code& error) {
            const auto size = std::filesystem::file_size(file, error);
            if (error) return std::string("-");
            const auto time = std::filesystem::last_write_time(file, error);
            if (error) return std::string("-");
            return std::to_string(size) + ":" + std::to_string(time.time_since_epoch().count());
        };
        std::error_code error;
        std::string result = "config=" + stamp(config_file, error) + ";directory=";
        error.clear();
        if (!std::filesystem::is_directory(profile_directory, error)) return result + "-";
        std::vector<std::string> entries;
        for (auto iterator = std::filesystem::recursive_directory_iterator(profile_directory,
                 std::filesystem::directory_options::skip_permission_denied, error);
             !error && iterator != std::filesystem::recursive_directory_iterator(); iterator.increment(error)) {
            std::error_code entry_error;
            if (iterator->is_directory(entry_error) && iterator->path().filename() == "mod-profiles") {
                iterator.disable_recursion_pending();
                continue;
            }
            if (!iterator->is_regular_file(entry_error) || iterator->path().extension() != ".json") continue;
            const auto name = iterator->path().filename().u8string();
            if (name.starts_with(u8"beta_")) continue;
            const auto relative = iterator->path().lexically_relative(profile_directory).generic_u8string();
            entries.push_back(std::string(relative.begin(), relative.end()) + "=" + stamp(iterator->path(), entry_error));
        }
        if (error) entries.push_back("<incomplete:" + std::to_string(error.value()) + ">");
        std::sort(entries.begin(), entries.end());
        for (const auto& entry : entries) result += entry + ";";
        return result;
    } catch (...) {
        return "<unavailable>";
    }
}

class InstalledProfilesMemo {
public:
    // `key` names the process, target and complete image identity. `scan` reads the catalog (and runs discovery) and
    // is called unless the last read had the same key and the catalog is unchanged, or when `fresh` is set.
    template <class Scan>
    InstalledProfiles Read(const std::string& key, const std::filesystem::path& config_file, bool fresh, Scan&& scan,
                           bool* reused = nullptr) {
        std::scoped_lock lock(mutex_);
        if (reused) *reused = false;
        if (!fresh && valid_ && key_ == key &&
            fingerprint_ == ProfileCatalogFingerprint(config_file, result_.directory)) {
            if (reused) *reused = true;
            return result_;
        }
        auto result = scan();
        valid_ = true;
        key_ = key;
        fingerprint_ = ProfileCatalogFingerprint(config_file, result.directory);
        result_ = result;
        return result;
    }

private:
    std::mutex mutex_;
    bool valid_{};
    std::string key_, fingerprint_;
    InstalledProfiles result_;
};
}
