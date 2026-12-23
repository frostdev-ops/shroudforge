// SPDX-License-Identifier: MIT
//! Kiln layer: run the start's ShroudForge asset pass outside the game (`kiln/abi/prepare_ahead.h`).
//!
//! Takes the exact same path as `prepare_startup_assets::run_startup` (`phase = "startup"`,
//! `run_with_local_schema`, working baseline check, retry-without-failed-mod, prepared stamp,
//! change journal), for an explicit game folder and target (`"enshrouded"` or `"enshrouded_server"`),
//! without starting a game process, loading native mod DLLs, or starting standalone ShroudForge's
//! Updater or controller.

use super::{
    already_applied, ensure_original_gamefiles, export_pass_needed, format_report,
    recover_failed_startup_for, require_game_stopped::ensure_no_other_game_process, run_inner_with,
};
use crate::LoaderError;
use std::path::Path;

fn acquire_startup_lease(path: &Path) -> Result<std::fs::File, AheadOutcome> {
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Err(AheadOutcome::Failed(format!(
            "could not create ShroudForge lock folder: {err}"
        )));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(path).map_err(|err| {
        #[cfg(windows)]
        let busy = matches!(err.raw_os_error(), Some(32 | 33));
        #[cfg(not(windows))]
        let busy = err.kind() == std::io::ErrorKind::WouldBlock;
        if busy {
            AheadOutcome::Busy(format!("asset startup is already active or locked: {err}"))
        } else {
            AheadOutcome::Failed(format!("could not open startup asset lock: {err}"))
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AheadOutcome {
    Applied,
    AlreadyApplied,
    Canceled(String),
    Busy(String),
    Failed(String),
}

fn validate_target(game_directory: &Path, target: &str) -> Result<&'static str, String> {
    let stem = match target {
        "enshrouded" => "enshrouded",
        "enshrouded_server" => "enshrouded_server",
        _ => return Err(format!("unsupported ShroudForge target: {target:?}")),
    };
    let exe = game_directory.join(format!("{stem}.exe"));
    if !exe.is_file() {
        return Err(format!("missing {} in {}", exe.display(), game_directory.display()));
    }
    Ok(stem)
}

fn game_running_here(game_directory: &Path) -> Result<(), String> {
    for stem in ["enshrouded", "enshrouded_server"] {
        if let Err(err) = ensure_no_other_game_process(stem, game_directory) {
            return Err(err.to_string());
        }
    }
    Ok(())
}

pub(crate) fn run_ahead(
    game_directory: &Path,
    target: &str,
    progress: Option<shroudforge_api::PassProgress>,
    cancel: Option<shroudforge_api::PassCancel>,
) -> AheadOutcome {
    let stem = match validate_target(game_directory, target) {
        Ok(stem) => stem,
        Err(why) => return AheadOutcome::Failed(why),
    };
    if cancel.as_ref().is_some_and(shroudforge_api::PassCancel::is_canceled) {
        return AheadOutcome::Canceled("canceled before start".into());
    }
    if let Err(why) = game_running_here(game_directory) {
        return AheadOutcome::Busy(why);
    }
    #[cfg(windows)]
    let _update_lease = match shroudforge_loader_config::update_queue_lock::acquire_queue_worker_mutex(
        game_directory,
    ) {
        Ok(Some(lease)) => lease,
        Ok(None) => return AheadOutcome::Busy("a ShroudForge update or restoration is running".into()),
        Err(err) => return AheadOutcome::Failed(err),
    };
    if let Err(err) = shroudforge_loader_config::config::initialize_loader_config(game_directory) {
        return AheadOutcome::Failed(err);
    }
    if let Err(err) = crate::run_hosted_migrations(game_directory) {
        return AheadOutcome::Failed(err);
    }
    ensure_original_gamefiles(game_directory, stem);

    let lock_path = shroudforge_loader_config::paths::startup_asset_lock(game_directory);
    let _lease = match acquire_startup_lease(&lock_path) {
        Ok(lease) => lease,
        Err(outcome) => return outcome,
    };

    let export_needed = match export_pass_needed(game_directory, stem) {
        Ok(v) => v,
        Err(err) => return AheadOutcome::Failed(err.to_string()),
    };
    match already_applied(game_directory, stem, export_needed) {
        Ok(true) => {
            tracing::debug!(
                target: "shroudforge::startup",
                "Pre-start KFC assets are already prepared for this game and mod configuration"
            );
            return AheadOutcome::AlreadyApplied;
        }
        Ok(false) => {}
        Err(err) => return AheadOutcome::Failed(err.to_string()),
    }

    let Some(game_utf8) = game_directory.to_str() else {
        return AheadOutcome::Failed(format!(
            "game directory is not valid UTF-8: {}",
            game_directory.display()
        ));
    };
    let environment = match shroudforge_package::ModEnvironment::load(game_utf8) {
        Ok(env) => env,
        Err(report) => return AheadOutcome::Failed(format_report(&report)),
    };
    let (startup_plan, plan_issues) =
        environment.plan_report_detailed(stem == "enshrouded_server", shroudforge_api::API_VERSION);
    let has_startup_mods = startup_plan
        .iter()
        .any(|item| item.info().requires_pregame());
    let has_previous_apply = shroudforge_loader_config::config::read_document(
        game_directory,
        shroudforge_game_assets::documents::APPLIED,
    )
    .ok()
    .is_some_and(|value| {
        matches!(
            value["status"].as_str(),
            Some("applied" | "preparing" | "failed")
        )
    });
    if !has_startup_mods && !has_previous_apply {
        for issue in plan_issues {
            tracing::warn!(
                target: "shroudforge::startup",
                mod_id = %issue.mod_id,
                code = %issue.code,
                detail = %issue.detail,
                "Startup mod skipped by dependency or compatibility planning"
            );
        }
        return AheadOutcome::AlreadyApplied;
    }

    // Re-check both host cancel and running game processes throughout the pass (and right before commit).
    let root_for_cancel = game_directory.to_path_buf();
    let user_cancel = cancel.clone();
    let combined_cancel = shroudforge_api::PassCancel::new(move || {
        user_cancel
            .as_ref()
            .is_some_and(shroudforge_api::PassCancel::is_canceled)
            || game_running_here(&root_for_cancel).is_err()
    });

    if combined_cancel.is_canceled() {
        return if cancel.as_ref().is_some_and(shroudforge_api::PassCancel::is_canceled) {
            AheadOutcome::Canceled("canceled before applying mods".into())
        } else {
            AheadOutcome::Busy("game started before applying mods".into())
        };
    }

    tracing::info!(
        target: "shroudforge::startup",
        target = stem,
        "Running ShroudForge startup asset pass ahead of game start"
    );
    match run_inner_with(game_directory, stem, "startup", progress, Some(combined_cancel)) {
        Ok(()) => AheadOutcome::Applied,
        Err(LoaderError::Canceled(why)) => AheadOutcome::Canceled(why),
        Err(err) => {
            let detail = err.to_string();
            let _ = shroudforge_logging::append(game_directory, 'W', "startup-assets", &detail);
            // Release startup_asset_lease before calling recovery, which acquires its own lease.
            drop(_lease);
            let _ = recover_failed_startup_for(game_directory, stem, &detail);
            AheadOutcome::Failed(detail)
        }
    }
}
