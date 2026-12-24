#[path = "asset_preparation/mod.rs"]
mod pregame;
#[cfg(any(windows, target_os = "linux"))]
#[path = "start_updater_controller.rs"]
// Kiln layer: only the Windows tests start it; a host-bundled runtime never does (kiln_updater_controller)
#[cfg_attr(not(all(test, windows)), allow(dead_code))]
mod start_updater_controller;
// Kiln layer (KR-2QZ6): cancels/drops standalone ShroudForge system installs while Kiln hosts the runtime
mod kiln_system_update_guard;
#[cfg(test)]
mod tests;
// Kiln layer: tests of the paths only a host-bundled runtime takes.
#[cfg(test)]
mod kiln_tests;
// Kiln layer: the host's skip list (kiln/abi/host_skip.h)
#[cfg(test)]
mod kiln_host_skip_tests;

use shroudforge_api::{IngameRuntime, ShroudForgeApi};
use std::any::Any;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use pregame::run as prepare;

#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("loader environment error: {0}")]
    Environment(String),
    #[error("pregame phase failed: {0}")]
    Pregame(String),
    #[error("pregame phase canceled: {0}")]
    Canceled(String),
    #[error("runtime initialization failed: {0}")]
    Runtime(String),
}

#[derive(Debug, Clone, Default)]
pub struct LoadReport {
    pub lua: Vec<String>,
}

/// Run update-versioned migrations with the installed updater before the loader
/// reads data that the update may have changed.
#[cfg(windows)]
pub fn run_post_install_migrations(root: &Path) -> Result<(), String> {
    use std::{io::Write, os::windows::process::CommandExt, process::Stdio, time::Duration};

    let executable = shroudforge_loader_config::paths::updater_executable(root);
    if !executable.is_file() {
        return run_hosted_migrations(root);
    }
    // Kiln layer: an Updater whose post-install steps are still to run is not asked from inside the game
    // (loader-config's kiln_updater): since 1.8.5 they wait for the game to close, the game that asks among them, and
    // can move dinput8.dll, Kiln's loader, to ShroudForge's recycle bin. The Updater runs them when it is next opened.
    if let Some(release) = shroudforge_loader_config::kiln_updater::pending(root) {
        let _ = shroudforge_logging::append(root, 'W', "updater", &format!(
            "ShroudForge's Updater has not finished installing ShroudForge {release}. Its post-install steps are not \
             run from inside the game: since ShroudForge 1.8.5 they wait for the game to close and can move \
             dinput8.dll (Kiln's loader) out of the game folder. Open ShroudForge's Updater once with the game closed \
             to finish them; this start goes on without the Updater"));
        return run_hosted_migrations(root);
    }
    let request = serde_json::to_vec(&serde_json::json!({
        "command": "run-post-install-maintenance"
    }))
    .map_err(|error| format!("could not encode post-install maintenance request: {error}"))?;

    for attempt in 0..40 {
        let mut child = std::process::Command::new(&executable)
            .args(["--request", "--root"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|error| format!("could not start the installed updater: {error}"))?;
        child
            .stdin
            .take()
            .ok_or("installed updater request stdin is unavailable")?
            .write_all(&request)
            .map_err(|error| format!("could not send post-install maintenance request: {error}"))?;
        let output = child
            .wait_with_output()
            .map_err(|error| format!("could not read post-install maintenance result: {error}"))?;
        let response: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("installed updater returned an invalid response: {error}"))?;
        if output.status.success() && response["ok"] == true {
            return Ok(());
        }
        let error = response["error"]
            .as_str()
            .unwrap_or("installed updater could not finish post-install maintenance");
        let worker_is_busy = error.contains("post-install maintenance was deferred")
            || error.contains("previous update queue finishes");
        if !worker_is_busy || attempt == 39 {
            let message = format!("post-install migration failed: {error}");
            let _ = shroudforge_logging::append(root, 'E', "updater", &message);
            return Err(message);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn run_post_install_migrations(root: &Path) -> Result<(), String> {
    run_hosted_migrations(root)
}

/// Kiln layer: the post-install migration a start needs where no ShroudForge Updater is installed (a runtime a host
/// bundles). An earlier ShroudForge kept the windows' `toggleKey`s as Windows virtual-key numbers; this one's loader
/// settings refuse a number ("Hotkey must be an SDL binding string"), so every startup asset pass failed at its first
/// read of the settings and no mod of the pass ran (kiln-win1, 2026-11-25: `debugConsole` 121, `worldEditor` 113,
/// `modloaderUi` 120). The Updater converts them after an install (`maintenance_jobs.rs`
/// `MigrateLegacyToggleKeys`, the first job it runs); without it they are converted here, the same way, before the
/// pass. Settings without a number are not written; settings with one are written as upstream's migration writes
/// them: read with the defaults and upstream's own updates of older settings, and replaced atomically.
pub(crate) fn run_hosted_migrations(root: &Path) -> Result<(), String> {
    match shroudforge_loader_config::config::migrate_legacy_toggle_key_settings(root) {
        Ok(true) => {
            let _ = shroudforge_logging::append(root, 'I', "updater",
                "The windows' toggle keys in ShroudForge's settings were Windows key numbers from an earlier \
                 ShroudForge; they were converted to key bindings, as ShroudForge's Updater does after an install");
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(error) => {
            let message = format!("could not convert the legacy toggle keys in ShroudForge's settings: {error}");
            let _ = shroudforge_logging::append(root, 'E', "updater", &message);
            Err(message)
        }
    }
}

/// Kiln layer: says once what of ShroudForge's settings file this release does not use, and keeps a broken one
/// (loader-config's kiln_lenient_settings.rs). Nothing of it stops the start.
pub(crate) fn report_settings(game: &Path) {
    use shroudforge_loader_config::kiln_settings::{Notice, startup_notice};
    let release = shroudforge_package::installed_release(game)
        .map_or_else(|| "(unknown release)".to_owned(), |version| version.to_string());
    let line = match startup_notice(game, &release) {
        Ok(None) => return,
        Ok(Some(Notice::Ignored { keys })) => format!(
            "ShroudForge {release} does not use these settings and starts without them (another ShroudForge version \
             wrote them, or they hold a value it cannot take): {}. The settings file keeps them.",
            keys.join(", ")
        ),
        Ok(Some(Notice::Broken { kept })) => format!(
            "ShroudForge's settings file is not a JSON object, so ShroudForge {release} starts with its default \
             settings. The file is kept as shroudforge/config/{}.",
            kept.file_name().unwrap_or_default().to_string_lossy()
        ),
        Err(error) => format!("Could not check ShroudForge's settings file: {error}"),
    };
    let _ = shroudforge_logging::append(game, 'W', "settings", &line);
}

/// Kiln layer (Kiln 0.2.0-dev.33.25, KR-2QZ6): a host-bundled runtime never starts ShroudForge's Updater controller
/// (`start_updater_controller.rs`). The only Updater it could start is a standalone ShroudForge's own, upstream's build,
/// in the same game folder. Its due-check queues a standalone system update (`automatic.queueUpdates`), and installing
/// that update puts ShroudForge's own loader (1.8.5: `dbghelp.dll`) back in the game folder beside the host's; that
/// loader then restores old backups over the game's files at every start. The host updates the ShroudForge it bundles
/// itself. Without an Updater nothing changes: upstream's start ran nothing there either. The `Result` keeps upstream's
/// call site as it was; this never fails.
#[cfg(any(windows, target_os = "linux"))]
fn kiln_updater_controller(root: &Path) -> Result<(), String> {
    if shroudforge_loader_config::paths::updater_executable(root).is_file() {
        let _ = shroudforge_logging::append(root, 'I', "config-controller",
            "A standalone ShroudForge's Updater is in this game folder. Kiln's ShroudForge does not start it, so it \
             does not check for or queue updates while you play: Kiln updates its own ShroudForge, and an update of \
             the standalone ShroudForge puts its own loader back in the game folder");
    }
    Ok(())
}

pub(crate) fn recycle_incompatible_game_asset_backups(
    root: &Path,
    target: &str,
) -> Result<(), String> {
    // Kiln layer: a runtime that a host bundles has no Updater. The outdated
    // pair is then set aside in ShroudForge's backups folder instead (on every
    // platform: the game is a Windows program, and its tests run on Linux too).
    // So it is while an installed Updater's post-install steps are still to run
    // (loader-config's kiln_updater: none are asked from inside the game).
    if let Some(result) =
        shroudforge_game_assets::working_baseline::set_aside_without_updater(root, target)
    {
        let folder = result?;
        tracing::warn!(target: "shroudforge::startup", target = target, folder = %folder.display(),
            "No ShroudForge Updater to ask (none is installed, or its post-install steps are still to run): the outdated working asset backups were set aside in ShroudForge's backups folder, not in the recycle bin");
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::{io::Write, os::windows::process::CommandExt, process::Stdio};

        let request = serde_json::json!({
            "command": "recycle-game-asset-backups",
            "target": target,
        });
        let executable = shroudforge_loader_config::paths::updater_executable(root);
        if !executable.is_file() {
            return Err(
                "ShroudForge Updater is unavailable, so the old asset backups were kept".into(),
            );
        }
        let mut child = std::process::Command::new(executable)
            .args(["--request", "--root"])
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|error| format!("could not start ShroudForge Updater: {error}"))?;
        child
            .stdin
            .take()
            .ok_or("ShroudForge Updater request stdin is unavailable")?
            .write_all(&serde_json::to_vec(&request).map_err(|error| error.to_string())?)
            .map_err(|error| format!("could not send recycle-bin request: {error}"))?;
        let output = child
            .wait_with_output()
            .map_err(|error| format!("could not read recycle-bin result: {error}"))?;
        let response: serde_json::Value =
            serde_json::from_slice(&output.stdout).map_err(|error| {
                format!("ShroudForge Updater returned an invalid response: {error}")
            })?;
        if output.status.success() && response["ok"] == true {
            Ok(())
        } else {
            Err(response["error"]
                .as_str()
                .unwrap_or("could not move the incompatible asset backups to the recycle bin")
                .to_owned())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (root, target);
        Err("moving incompatible game asset backups to the recycle bin is available on Windows only".into())
    }
}

pub struct ModLoader {
    api: Option<ShroudForgeApi>,
    runtime: Option<IngameRuntime>,
    is_client: bool,
    // Kiln layer (KR-2QZ6): cancels/drops standalone system updates during play and at exit
    update_guard: Option<kiln_system_update_guard::PeriodicGuard>,
}

impl ModLoader {
    pub fn new(api: ShroudForgeApi, is_client: bool) -> Self {
        Self {
            api: Some(api),
            runtime: None,
            is_client,
            update_guard: None,
        }
    }

    pub fn load_directory(&mut self, game: impl AsRef<Path>) -> Result<LoadReport, LoaderError> {
        let game = game.as_ref();
        self.update_guard = kiln_system_update_guard::hosted_by_kiln()
            .then(|| kiln_system_update_guard::PeriodicGuard::new(game.to_path_buf()));
        let root = game
            .to_str()
            .ok_or_else(|| LoaderError::Environment("game path is not UTF-8".into()))?;
        let environment = shroudforge_package::ModEnvironment::load(root)
            .map_err(|report| LoaderError::Environment(format!("{report:?}")))?;
        let file_name = if self.is_client {
            "enshrouded"
        } else {
            "enshrouded_server"
        };
        let runtime = match &self.api {
            Some(api) => IngameRuntime::start(&environment, api.clone(), file_name),
            None => IngameRuntime::start_live(&environment, file_name),
        }
        .map_err(|error| LoaderError::Runtime(error.to_string()))?;
        let report = LoadReport {
            lua: runtime.active_mod_ids(),
        };
        self.runtime = Some(runtime);
        Ok(report)
    }

    pub fn update(&mut self, delta_seconds: f64) {
        if let Some(guard) = &mut self.update_guard {
            guard.poll();
        }
        if let Some(runtime) = &mut self.runtime {
            runtime.update(delta_seconds);
        }
    }

    pub(crate) fn flush_update_guard(&mut self) {
        if let Some(guard) = &mut self.update_guard {
            guard.flush();
        }
    }
}

#[repr(C)]
pub struct RuntimeHandle(ModLoader);

/// Receives native game-profile discovery messages and appends them to the
/// same process log that the Debug Console reads. This optional host export is
/// independent of the KFC runtime provider ABI.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_game_profile_discovery_log(
    level: u8,
    game_root: *const u16,
    message: *const std::ffi::c_char,
) {
    use std::{
        ffi::{CStr, OsString},
        os::windows::ffi::OsStringExt,
        path::PathBuf,
    };

    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if game_root.is_null()
            || message.is_null()
            || !matches!(level, b'T' | b'D' | b'I' | b'W' | b'E')
        {
            return;
        }
        let mut length = 0usize;
        unsafe {
            while length < 32768 && *game_root.add(length) != 0 {
                length += 1;
            }
        }
        if length == 0 || length == 32768 {
            return;
        }
        let root = PathBuf::from(OsString::from_wide(unsafe {
            std::slice::from_raw_parts(game_root, length)
        }));
        let detail = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        let _ =
            shroudforge_logging::append(root, char::from(level), "game-profile-discovery", &detail);
    }));
}

fn panic_detail(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "panic payload was not a string".to_owned()
    }
}

fn game_process_role() -> &'static str {
    match std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase())
        })
        .as_deref()
    {
        Some("enshrouded_server.exe" | "enshrouded_server") => "server",
        Some("enshrouded.exe" | "enshrouded") => "client",
        _ => "process",
    }
}

fn prepare_native_dlls_before_game_entry(game: &Path) -> bool {
    let role = game_process_role();
    let is_server = role == "server";
    match std::panic::catch_unwind(|| shroudforge_api::prepare_native_dlls(game, is_server)) {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            shroudforge_logging::capture_diagnostic_error(
                game,
                shroudforge_logging::DiagnosticCategory::ModStartupErrors,
                role,
                "native-mod-dll",
                "native_mod_dll_preparation_failed",
                "dll-prepare",
                None,
            );
            let _ = shroudforge_logging::append(game, 'E', "dll-manager", &error);
            false
        }
        Err(payload) => {
            shroudforge_logging::capture_diagnostic_error(
                game,
                shroudforge_logging::DiagnosticCategory::ModStartupErrors,
                role,
                "native-mod-dll",
                "native_mod_dll_preparation_panicked",
                "dll-prepare",
                None,
            );
            let _ = shroudforge_logging::append(
                game,
                'E',
                "dll-manager",
                &format!("Native DLL preparation failed: {}", panic_detail(&*payload)),
            );
            false
        }
    }
}

/// Kiln layer (kiln/abi/host_skip.h): the host names packages (mod.json ids, one per line, UTF-16, NUL-terminated)
/// that are off for this start. Each manifest read in this process then has them switched off; their files are not
/// changed. Additive. False, and nothing taken, for an invalid list or once `shroudforge_prepare_startup` has begun.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_host_skip_packages(ids: *const u16) -> bool {
    std::panic::catch_unwind(|| {
        if ids.is_null() {
            return false;
        }
        let mut length = 0usize;
        unsafe {
            while length < 65536 && *ids.add(length) != 0 {
                length += 1;
            }
        }
        if length == 0 || length == 65536 {
            return false;
        }
        let Ok(text) = String::from_utf16(unsafe { std::slice::from_raw_parts(ids, length) }) else {
            return false;
        };
        shroudforge_package::kiln_host_skip::HOST_SKIP.add(text.split('\n'))
    })
    .unwrap_or(false)
}

/// Kiln layer (kiln/abi/prepare_ahead.h): optional C progress callback registered for startup passes.
pub type ShroudforgePassProgressFn = unsafe extern "C" fn(
    stage: *const std::ffi::c_char,
    mod_id: *const std::ffi::c_char,
    mod_name: *const std::ffi::c_char,
    current: u32,
    total: u32,
    user: *mut std::ffi::c_void,
);

/// Kiln layer (kiln/abi/prepare_ahead.h): optional C cancellation callback for `shroudforge_prepare_ahead`.
pub type ShroudforgePassCancelFn = unsafe extern "C" fn(user: *mut std::ffi::c_void) -> bool;

thread_local! {
    static PASS_PROGRESS_CB: std::cell::RefCell<Option<shroudforge_api::PassProgress>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn current_pass_progress() -> Option<shroudforge_api::PassProgress> {
    PASS_PROGRESS_CB.with(|slot| slot.borrow().clone())
}

fn wrap_progress_callback(
    progress: Option<ShroudforgePassProgressFn>,
    user: *mut std::ffi::c_void,
) -> Option<shroudforge_api::PassProgress> {
    let cb = progress?;
    let user_addr = user as usize;
    Some(shroudforge_api::PassProgress::new(
        move |stage, mod_id, mod_name, current, total| {
            let Ok(c_stage) = std::ffi::CString::new(stage) else { return };
            let Ok(c_id) = std::ffi::CString::new(mod_id) else { return };
            let Ok(c_name) = std::ffi::CString::new(mod_name) else { return };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                cb(
                    c_stage.as_ptr(),
                    c_id.as_ptr(),
                    c_name.as_ptr(),
                    current,
                    total,
                    user_addr as *mut std::ffi::c_void,
                );
            }));
        },
    ))
}

fn wrap_cancel_callback(
    cancel: Option<ShroudforgePassCancelFn>,
    user: *mut std::ffi::c_void,
) -> Option<shroudforge_api::PassCancel> {
    let cb = cancel?;
    let user_addr = user as usize;
    Some(shroudforge_api::PassCancel::new(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            cb(user_addr as *mut std::ffi::c_void)
        }))
        .unwrap_or(false)
    }))
}

fn write_c_reason(reason: *mut std::ffi::c_char, reason_size: usize, words: &str) {
    if reason.is_null() || reason_size == 0 {
        return;
    }
    let mut end = words.len().min(reason_size - 1);
    while !words.is_char_boundary(end) {
        end -= 1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr(), reason.cast::<u8>(), end);
        *reason.add(end) = 0;
    }
}

/// Kiln layer (kiln/abi/prepare_ahead.h): registers (or clears with NULL) a per-thread progress callback for
/// `shroudforge_prepare_startup` so the host can observe `(mod_id, mod_name, n, m)` while startup preparation runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_set_pass_progress(
    progress: Option<ShroudforgePassProgressFn>,
    user: *mut std::ffi::c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        PASS_PROGRESS_CB.with(|slot| {
            *slot.borrow_mut() = wrap_progress_callback(progress, user);
        });
    }));
}

/// Kiln layer (kiln/abi/prepare_ahead.h): runs the start's ShroudForge asset pass outside the game for an explicit
/// game folder and target (`"enshrouded"` or `"enshrouded_server"`). Return codes:
///  1 applied, 0 already applied / nothing to do, 2 canceled cleanly, -1 busy, -2 failed (`reason`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_prepare_ahead(
    game: *const u16,
    target: *const std::ffi::c_char,
    progress: Option<ShroudforgePassProgressFn>,
    cancel: Option<ShroudforgePassCancelFn>,
    user: *mut std::ffi::c_void,
    reason: *mut std::ffi::c_char,
    reason_size: usize,
) -> i32 {
    fn parse_game(game: *const u16) -> Option<PathBuf> {
        let mut length = 0usize;
        while !game.is_null() && length < 32768 && unsafe { *game.add(length) } != 0 {
            length += 1;
        }
        if length == 0 || length == 32768 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(game, length)
        })))
    }
    fn parse_target<'a>(target: *const std::ffi::c_char) -> Option<&'a str> {
        if target.is_null() {
            return None;
        }
        unsafe { std::ffi::CStr::from_ptr(target) }.to_str().ok()
    }
    let (code, words) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(root) = parse_game(game) else {
            return (-2, "no game folder was given".to_owned());
        };
        let Some(target_str) = parse_target(target) else {
            return (-2, "no valid UTF-8 target was given".to_owned());
        };
        let _ = shroudforge_logging::initialize(&root, false);
        for id in shroudforge_package::kiln_host_skip::HOST_SKIP.seal() {
            let _ = shroudforge_logging::append(
                &root,
                'I',
                "host-skip",
                &format!(
                    "{id}: off in the host's profile, so it does not run this start; its files are not changed"
                ),
            );
        }
        let started = std::time::Instant::now();
        let prog = wrap_progress_callback(progress, user);
        let canc = wrap_cancel_callback(cancel, user);
        match pregame::run_ahead(&root, target_str, prog, canc) {
            pregame::AheadOutcome::Applied => {
                let _ = shroudforge_logging::append(
                    &root,
                    'I',
                    "startup-assets",
                    &format!(
                        "Pre-start startup asset pass completed in {} ms",
                        started.elapsed().as_millis()
                    ),
                );
                (1, String::new())
            }
            pregame::AheadOutcome::AlreadyApplied => (0, String::new()),
            pregame::AheadOutcome::Canceled(why) => (2, why),
            pregame::AheadOutcome::Busy(why) => (-1, why),
            pregame::AheadOutcome::Failed(why) => (-2, why),
        }
    }))
    .unwrap_or_else(|payload| {
        let reason = pregame::startup_panic_reason(&*payload);
        if let Some(root) = parse_game(game) {
            let _ = shroudforge_logging::initialize(&root, false);
            let _ = shroudforge_logging::append(&root, 'E', "startup-assets", &reason);
            let _ = shroudforge_logging::append(
                &root,
                'I',
                "startup-assets",
                &pregame::startup_panic_detail(&*payload),
            );
            if let Some(target_str) = parse_target(target)
                && matches!(target_str, "enshrouded" | "enshrouded_server")
            {
                let _ = pregame::recover_failed_startup_for(&root, target_str, &reason);
            }
        }
        (-2, reason)
    });
    write_c_reason(reason, reason_size, &words);
    code
}

/// Kiln layer (kiln/abi/restore_clean.h): Kiln's "Play once: Without mods". The clean copy of the game data goes back
/// only over the output ShroudForge's last startup pass left, as that pass's record proves it, and nothing else runs
/// (asset_preparation/kiln_restore_clean.rs). 1 restored, 0 nothing to put back, -1 left as it is (nothing written), -2
/// the restore did not complete; `reason` (UTF-8, NUL-terminated, cut to `reason_size`; may be null) says why.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_restore_clean(
    game: *const u16,
    reason: *mut std::ffi::c_char,
    reason_size: usize,
) -> i32 {
    let (code, words) = std::panic::catch_unwind(|| {
        let mut length = 0usize;
        while !game.is_null() && length < 32768 && unsafe { *game.add(length) } != 0 {
            length += 1;
        }
        if length == 0 || length == 32768 {
            return (-1, "no game folder was given".to_owned());
        }
        let root = PathBuf::from(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(game, length) }));
        let _ = shroudforge_logging::initialize(&root, false);
        match pregame::restore_clean(&root) {
            pregame::Restore::Restored => (1, String::new()),
            pregame::Restore::Nothing(why) => (0, why),
            pregame::Restore::Untouched(why) => (-1, why),
            pregame::Restore::Failed(why) => (-2, why),
        }
    })
    .unwrap_or_else(|_| (-2, "ShroudForge stopped on an unexpected error".to_owned()));
    if !reason.is_null() && reason_size > 0 {
        let mut end = words.len().min(reason_size - 1);
        while !words.is_char_boundary(end) {
            end -= 1;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(words.as_ptr(), reason.cast::<u8>(), end);
            *reason.add(end) = 0;
        }
    }
    code
}

/// Restore the verified vanilla asset pair without starting the mod runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_prepare_vanilla(game: *const u16) -> bool {
    if game.is_null() {
        return false;
    }
    let result = std::panic::catch_unwind(|| {
        let mut length = 0usize;
        unsafe {
            while length < 32768 && *game.add(length) != 0 {
                length += 1;
            }
        }
        if length == 0 || length == 32768 {
            return false;
        }
        let root = PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(game, length)
        }));
        let _ = shroudforge_logging::initialize(&root, false);
        match pregame::prepare_vanilla(&root) {
            Ok(()) => true,
            Err(error) => {
                shroudforge_logging::capture_diagnostic_error(
                    &root,
                    shroudforge_logging::DiagnosticCategory::ApplicationErrors,
                    game_process_role(),
                    "startup-assets",
                    "vanilla_asset_preparation_failed",
                    "vanilla-restore",
                    None,
                );
                let _ = shroudforge_logging::append(
                    &root,
                    'E',
                    "startup-assets",
                    &format!("Vanilla preparation failed: {error}"),
                );
                false
            }
        }
    });
    result.unwrap_or(false)
}

/// Applies stale pregame asset mods from the bootstrap thread before the live
/// ECS runtime is created. This lets a normal game start use the bundled
/// loader instead of requiring a separate `prepare` command.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_prepare_startup(game: *const u16) -> bool {
    fn path(value: *const u16) -> Option<PathBuf> {
        if value.is_null() {
            return None;
        }
        let mut length = 0;
        unsafe {
            while *value.add(length) != 0 {
                length += 1;
            }
        }
        Some(PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(value, length)
        })))
    }
    match std::panic::catch_unwind(|| {
        let Some(game) = path(game) else {
            return false;
        };
        let _ = shroudforge_logging::initialize(&game, false);
        // Kiln layer: the host's list is fixed from here on (kiln/abi/host_skip.h)
        for id in shroudforge_package::kiln_host_skip::HOST_SKIP.seal() {
            let _ = shroudforge_logging::append(&game, 'I', "host-skip", &format!(
                "{id}: off in the host's profile, so it does not run this start; its files are not changed"));
        }
        let started = std::time::Instant::now();
        let migrations_ready = match run_post_install_migrations(&game) {
            Ok(()) => true,
            Err(error) => {
                shroudforge_logging::capture_diagnostic_error(
                    &game,
                    shroudforge_logging::DiagnosticCategory::UpdateFailures,
                    game_process_role(),
                    "updater-maintenance",
                    "updater_migration_failed",
                    "pre-startup-maintenance",
                    None,
                );
                let _ = shroudforge_logging::append(
                    &game,
                    'E',
                    "updater",
                    &format!("Post-install migrations failed before startup preparation: {error}"),
                );
                false
            }
        };
        report_settings(&game); // Kiln layer: after the migrations, which convert an earlier ShroudForge's values
        let startup_result = pregame::run_startup(&game);
        // Kiln layer (KR-2QZ6): when Kiln hosts this runtime, clear stale standalone system updates and cancel
        // any active standalone system install before the game runs, regardless of whether maintenance ran.
        if kiln_system_update_guard::hosted_by_kiln() {
            let _ = kiln_system_update_guard::guard_startup(&game);
        }
        // Kiln layer: nor is the Updater's controller started while its post-install steps are still to run
        // (loader-config's kiln_updater; `run_post_install_migrations` above said so), nor ever by a host-bundled
        // runtime (kiln_updater_controller)
        #[cfg(any(windows, target_os = "linux"))]
        if migrations_ready
            && shroudforge_loader_config::kiln_updater::pending(&game).is_none()
            && let Err(error) = kiln_updater_controller(&game)
        {
            let _ = shroudforge_logging::append(
                &game,
                'E',
                "config-controller",
                &format!("Could not start headless config controller: {error}"),
            );
        }
        let assets_ready = match startup_result {
            Ok(()) => {
                let message = format!(
                    "Early startup asset pass completed in {} ms",
                    started.elapsed().as_millis()
                );
                let _ = shroudforge_logging::append(&game, 'I', "startup-assets", &message);
                true
            }
            Err(error) => {
                let detail = error.to_string();
                let _ = shroudforge_logging::append(&game, 'W', "startup-assets", &detail);
                let recovered = pregame::recover_failed_startup(&game, &detail);
                if recovered {
                    shroudforge_logging::capture_diagnostic_warning(
                        &game,
                        shroudforge_logging::DiagnosticCategory::SelectedWarnings,
                        game_process_role(),
                        "startup-assets",
                        "startup_asset_failure_recovered",
                        "recovery",
                    );
                } else {
                    shroudforge_logging::capture_diagnostic_error(
                        &game,
                        shroudforge_logging::DiagnosticCategory::ModStartupErrors,
                        game_process_role(),
                        "startup-assets",
                        "startup_asset_preparation_failed",
                        "asset-prepare",
                        None,
                    );
                }
                recovered
            }
        };
        assets_ready && prepare_native_dlls_before_game_entry(&game)
    }) {
        Ok(result) => result,
        Err(payload) => {
            if let Some(game) = path(game) {
                let _ = shroudforge_logging::initialize(&game, false);
                let _ = shroudforge_logging::capture_diagnostic_error(
                    &game,
                    shroudforge_logging::DiagnosticCategory::ModStartupErrors,
                    game_process_role(),
                    "startup-assets",
                    "startup_asset_preparation_panicked",
                    "asset-prepare",
                    None,
                );
                // Kiln layer: one line a player can read, naming the package that ran (report_startup_panic.rs)
                let assets_ready = pregame::report_startup_panic(&game, &*payload);
                return assets_ready && prepare_native_dlls_before_game_entry(&game);
            }
            false
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_create(game: *const u16) -> *mut RuntimeHandle {
    fn path(value: *const u16) -> Option<PathBuf> {
        if value.is_null() {
            return None;
        }
        let mut length = 0;
        unsafe {
            while *value.add(length) != 0 {
                length += 1;
            }
        }
        Some(PathBuf::from(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(value, length)
        })))
    }
    fn append_runtime_log(game: &Path, message: &str) {
        let _ = shroudforge_logging::append(game, 'E', "runtime", message);
    }
    fn create_runtime(game: PathBuf) -> Result<RuntimeHandle, String> {
        let _ = shroudforge_logging::initialize(&game, false);
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let name = executable
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let is_client = if name.eq_ignore_ascii_case("enshrouded.exe") {
            true
        } else if name.eq_ignore_ascii_case("enshrouded_server.exe") {
            false
        } else {
            return Err(format!("unsupported host process: {name}"));
        };
        let mut loader = ModLoader {
            api: None,
            runtime: None,
            is_client,
            update_guard: None,
        };
        loader
            .load_directory(&game)
            .map_err(|error| format!("mod loading failed at {}: {error}", game.display()))?;
        Ok(RuntimeHandle(loader))
    }
    // Kiln layer: a panic in the running update is logged with its step and location (kiln_update_step.rs)
    shroudforge_api::kiln_update_step::install_panic_hook();
    match std::panic::catch_unwind(|| {
        let Some(game) = path(game) else {
            return std::ptr::null_mut();
        };
        kiln_set_update_game(&game);
        match create_runtime(game.clone()) {
            Ok(handle) => Box::into_raw(Box::new(handle)),
            Err(error) => {
                shroudforge_logging::capture_diagnostic_error(
                    &game,
                    shroudforge_logging::DiagnosticCategory::ModStartupErrors,
                    game_process_role(),
                    "mod-runtime",
                    "mod_runtime_initialization_failed",
                    "runtime-create",
                    None,
                );
                append_runtime_log(&game, &format!("Runtime initialization failed: {error}"));
                std::ptr::null_mut()
            }
        }
    }) {
        Ok(handle) => handle,
        Err(payload) => {
            if let Some(game) = path(game) {
                let _ = shroudforge_logging::initialize(&game, false);
                append_runtime_log(
                    &game,
                    &format!(
                        "Rust panic during runtime initialization: {}",
                        panic_detail(&*payload)
                    ),
                );
            }
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_update(
    handle: *mut RuntimeHandle,
    delta_seconds: f64,
) -> bool {
    if handle.is_null() {
        return false;
    }
    use shroudforge_api::kiln_update_step as step;
    step::begin_turn();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        (*handle).0.update(delta_seconds)
    })) {
        Ok(()) => {
            step::end_turn();
            true
        }
        Err(payload) => {
            // Kiln layer (KR-4HAR): upstream returned false without a word, so the host's log said only that the
            // update failed. One error line: where the update was and what panicked. The step stays readable for the
            // host (shroudforge_kiln_update_step).
            let line = step::stopped_line(&step::current(), step::take_panic().as_deref(), &panic_detail(&*payload));
            kiln_log_update_error(&line);
            false
        }
    }
}

/// Kiln layer: the game folder of the runtime `shroudforge_create` made, for `shroudforge_update`'s one error line.
static KILN_UPDATE_GAME: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn kiln_set_update_game(game: &Path) {
    if let Ok(mut slot) = KILN_UPDATE_GAME.lock() {
        *slot = Some(game.to_path_buf());
    }
}

fn kiln_log_update_error(line: &str) {
    let game = KILN_UPDATE_GAME.lock().ok().and_then(|slot| slot.clone());
    if let Some(game) = game {
        let _ = shroudforge_logging::append(&game, 'E', "runtime", line);
    }
}

/// Kiln layer (kiln/abi/update_step.h): what the running update was in, for the host's report after a failed turn (a
/// fault the host caught, or false). UTF-8, NUL-terminated, cut to `size` at a character boundary; returns the full
/// length; "" (0) outside an update. Call it on the thread that called `shroudforge_update`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_kiln_update_step(out: *mut std::ffi::c_char, size: usize) -> usize {
    std::panic::catch_unwind(|| unsafe { shroudforge_api::kiln_update_step::copy_current(out, size) }).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shroudforge_destroy(handle: *mut RuntimeHandle) {
    if !handle.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut boxed = unsafe { Box::from_raw(handle) };
            // Kiln layer (KR-2QZ6): catch a last-second standalone system update before the game exits
            boxed.0.flush_update_guard();
            drop(boxed);
        }));
    }
}
