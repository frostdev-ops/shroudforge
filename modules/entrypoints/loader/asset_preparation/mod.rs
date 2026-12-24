mod apply_asset_mods;
mod capture_original_game_files;
mod check_asset_preparation;
// Kiln layer
mod kiln_restore_clean;
mod lock_startup_assets;
mod parse_game_assets;
// Kiln layer
mod prepare_ahead;
mod prepare_game_assets;
mod prepare_startup_assets;
mod recover_failed_startup_assets;
// Kiln layer
mod report_startup_panic;
mod require_game_stopped;
// Kiln layer
mod retry_without_failed_mod;
mod select_game_target;

use apply_asset_mods::{run_inner, run_inner_with};
use capture_original_game_files::ensure_original_gamefiles;
use check_asset_preparation::{already_applied, export_pass_needed};
use lock_startup_assets::startup_asset_lease;
pub(crate) use prepare_ahead::{AheadOutcome, run_ahead};
pub use prepare_game_assets::run;
pub(crate) use prepare_startup_assets::{prepare_vanilla, run_startup};
pub(crate) use kiln_restore_clean::{Restore, restore_clean};
pub(crate) use recover_failed_startup_assets::{recover_failed_startup, recover_failed_startup_for};
pub(crate) use report_startup_panic::{
    report_startup_panic, startup_panic_detail, startup_panic_reason,
};
use require_game_stopped::ensure_game_stopped;
use retry_without_failed_mod::{Retry, failed_mod, run_once_more};
use select_game_target::{process_target_name, target_name};

fn format_report(report: &shroudforge_package::ModEnvironmentErrorReport) -> String {
    if let Some(error) = &report.error {
        return error.to_string();
    }
    report
        .mods
        .iter()
        .map(|value| format!("{}: {}", value.path, value.error))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests;
// Kiln layer
#[cfg(test)]
mod kiln_retry_tests;
// Kiln layer
#[cfg(test)]
mod kiln_newer_settings_tests;
// Kiln layer
#[cfg(test)]
mod kiln_baseline_tests;
// Kiln layer
#[cfg(test)]
mod kiln_exports_reuse_tests;
// Kiln layer
#[cfg(test)]
mod kiln_same_pass_content_tests;
// Kiln layer
#[cfg(test)]
mod kiln_restore_clean_tests;
// Kiln layer
#[cfg(test)]
mod kiln_prepare_ahead_tests;
