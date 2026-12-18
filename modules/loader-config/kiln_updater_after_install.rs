//! Kiln layer (frostdev-ops/shroudforge, Kiln 0.2.0-dev.33.18): whether ShroudForge's Updater still has to run the
//! post-install steps of the release it installed.
//!
//! From inside the game the runtime hands work to an installed Updater (`<game>/shroudforge/shroudforge-updater.exe`):
//! the post-install maintenance before each startup asset pass (`run_post_install_migrations`), the recycle of the
//! outdated working backups after a game update, and the config controller. The Updater starts every request with the
//! post-install steps of the installed release when its queue does not name that release as done yet (upstream's
//! `maintenance_jobs::run_after_install`). Since 1.8.5 those steps include `migration.legacy-shroudforge-dlls`, which
//! runs after every install: it first waits until no Enshrouded process of the game folder runs, the game that asked
//! among them (which waits for the Updater's answer, so that start never goes on), and then moves `winmm.dll`,
//! `dinput8.dll`, `shroudforge/shroudforge-runtime.dll` and `shroudforge/kfc-runtime.dll` to ShroudForge's recycle bin
//! when one of its two latest update records lists them, by name. Next to Kiln, `dinput8.dll` is Kiln's loader.
//!
//! [`pending`] answers that release while its post-install steps are still to run, and the runtime then leaves the
//! Updater alone for that start: the Updater runs them itself, with the game closed, when the player next opens it (it
//! runs them first thing, `run_updater_window`). Its post-install steps are pending when the Updater is installed,
//! ShroudForge's state names an installed release (`updates`: `status` "installed", `version`, `build` and
//! `installedAt`, read as the Updater's `read_install_receipt` reads them) and the Updater's queue
//! (`update-queue.json` in its updates folder) does not name that release in `lastAfterInstall`, also when the queue
//! cannot be read (the Updater then takes it for an empty one). `None` without an Updater, without such a release and
//! when ShroudForge's state cannot be read: the Updater then refuses the request with that error and waits for nothing.

use serde_json::{Value, json};
use std::path::Path;

/// The installed release whose post-install steps ShroudForge's Updater has not run yet (`"1.8.5 build 49872768295"`),
/// or `None` (see the module documentation).
pub fn pending(root: &Path) -> Option<String> {
    if !crate::paths::updater_executable(root).is_file() {
        return None;
    }
    let receipt = install_receipt(&crate::config::read_state_section(root, "updates").ok()??)?;
    let queue = std::fs::read(crate::paths::updates_dir(root).join("update-queue.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    if queue.is_some_and(|queue| queue.get("lastAfterInstall") == Some(&receipt)) {
        return None;
    }
    Some(format!(
        "{} build {}",
        receipt["version"].as_str().unwrap_or_default(),
        receipt["build"].as_str().unwrap_or_default()
    ))
}

/// The Updater's record of the installed release, as its `maintenance_jobs::read_install_receipt` makes it.
fn install_receipt(updates: &Value) -> Option<Value> {
    if updates["status"] != "installed" {
        return None;
    }
    let version = updates["version"].as_str().filter(|value| !value.trim().is_empty())?;
    let build = updates["build"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| updates["build"].as_u64().map(|value| value.to_string()))?;
    let installed_at = updates["installedAt"].as_u64()?;
    Some(json!({"version": version, "build": build, "installedAt": installed_at}))
}

#[cfg(test)]
mod kiln_updater_after_install_tests {
    use super::pending;
    use serde_json::json;
    use std::fs;

    fn write(root: &std::path::Path, relative: &str, content: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn state(root: &std::path::Path, updates: serde_json::Value) {
        write(root, "shroudforge/state.json", json!({"schemaVersion": 1, "updates": updates}).to_string().as_bytes());
    }

    fn queue(root: &std::path::Path, last: serde_json::Value) {
        let value = json!({"schemaVersion": 1, "items": [], "run": null, "lastAfterInstall": last});
        write(root, "shroudforge/updates/update-queue.json", value.to_string().as_bytes());
    }

    #[test]
    fn the_updaters_post_install_steps_are_pending_until_its_queue_names_the_installed_release() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let installed = json!({"status": "installed", "version": "1.8.5", "build": "49872768295", "installedAt": 1766000000});
        // no Updater: nothing to leave alone, whatever the state says
        state(root, installed.clone());
        assert_eq!(pending(root), None);

        write(root, "shroudforge/shroudforge-updater.exe", b"program");
        // no queue yet: the Updater would take an empty one and run the steps
        assert_eq!(pending(root).as_deref(), Some("1.8.5 build 49872768295"));
        // the queue names another release, or none
        queue(root, json!({"version": "1.8.4", "build": "48349379134", "installedAt": 1765000000}));
        assert_eq!(pending(root).as_deref(), Some("1.8.5 build 49872768295"));
        queue(root, json!(null));
        assert!(pending(root).is_some());
        // the same release, but another install of it
        queue(root, json!({"version": "1.8.5", "build": "49872768295", "installedAt": 1766000001}));
        assert!(pending(root).is_some());
        // a queue that is not JSON: the Updater reads an empty one
        write(root, "shroudforge/updates/update-queue.json", b"{ \"items\": ");
        assert!(pending(root).is_some());
        // done: the queue names exactly the installed release
        queue(root, json!({"installedAt": 1766000000, "build": "49872768295", "version": "1.8.5"}));
        assert_eq!(pending(root), None);

        // a numeric build is the Updater's string, as its receipt has it
        state(root, json!({"status": "installed", "version": "1.8.5", "build": 49872768295u64, "installedAt": 1766000000}));
        assert_eq!(pending(root), None);
        queue(root, json!(null));
        assert_eq!(pending(root).as_deref(), Some("1.8.5 build 49872768295"));
    }

    #[test]
    fn without_a_whole_install_record_nothing_is_pending() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(root, "shroudforge/shroudforge-updater.exe", b"program");
        // no state, no updates section
        assert_eq!(pending(root), None);
        state(root, json!({}));
        assert_eq!(pending(root), None);
        // not installed, or a field missing: the Updater has no receipt either
        for updates in [
            json!({"status": "staged", "version": "1.8.5", "build": "1", "installedAt": 1}),
            json!({"status": "installed", "version": " ", "build": "1", "installedAt": 1}),
            json!({"status": "installed", "build": "1", "installedAt": 1}),
            json!({"status": "installed", "version": "1.8.5", "installedAt": 1}),
            json!({"status": "installed", "version": "1.8.5", "build": "1"}),
        ] {
            state(root, updates.clone());
            assert_eq!(pending(root), None, "{updates}");
        }
        // a state the schema refuses: the Updater refuses the request with that error and waits for nothing
        write(root, "shroudforge/state.json", b"{\"schemaVersion\": 2}");
        assert_eq!(pending(root), None);
        write(root, "shroudforge/state.json", b"not json");
        assert_eq!(pending(root), None);
    }
}
