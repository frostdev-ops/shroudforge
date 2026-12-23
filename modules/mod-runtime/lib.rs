pub mod documents;
use kfc::{ResourceReference, TypeDefinition};
use shroudforge_compatibility::GameContract;
use std::path::PathBuf;
use std::sync::Arc;

mod ingame;
// Kiln layer: what the running update was doing when it stopped (kiln/abi/update_step.h).
pub mod kiln_update_step;
mod logging;
mod lua;
mod native_bridge;
mod native_dlls;
pub mod reflection;
mod session;
mod startup;
mod type_aliases;
use ingame as runtime;
use lua::bindings as env;
use lua::definitions as definition;
use lua::eml;
use lua::mod_runner as runner;
use reflection as runtime_resolution;
use shroudforge_runtime_bridge as runtime_provider;
use startup::cache;
use startup::open_game_assets as game_files;

pub const API_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Deployed contract must describe this binary, not invent native capabilities.
/// ECS readiness and per-component compatibility are still checked at call time.
pub fn runtime_operations(_root: &std::path::Path) -> anyhow::Result<Vec<String>> {
    let value =
        lua::shroudforge::v1::read_runtime_operations::catalog().map_err(anyhow::Error::msg)?;
    shroudforge_loader_config::config::validate_document(_root, crate::documents::API, &value)
        .map_err(anyhow::Error::msg)?;
    lua::shroudforge::v1::read_runtime_operations::operations().map_err(anyhow::Error::msg)
}

/// Parsed and compatibility-verified game model used by the Lua API.
#[derive(Clone)]
pub struct ShroudForgeApi {
    contract: Arc<GameContract>,
}

impl ShroudForgeApi {
    pub fn new(contract: GameContract) -> Self {
        Self {
            contract: Arc::new(contract),
        }
    }

    pub fn game_version(&self) -> &str {
        &self.contract.schema().game_version
    }

    pub fn parser_id(&self) -> &str {
        &self.contract.schema().parser
    }

    pub fn type_by_name(&self, name: &str) -> Option<&TypeDefinition> {
        self.contract.schema().types.get(name)
    }

    pub fn types(&self) -> impl Iterator<Item = &TypeDefinition> {
        self.contract.schema().types.values()
    }

    pub fn resource_types(&self) -> impl Iterator<Item = (&str, usize)> {
        self.contract
            .schema()
            .resources
            .iter()
            .map(|(name, values)| (name.as_str(), values.len()))
    }

    pub fn resources(&self, type_name: &str) -> &[ResourceReference] {
        self.contract
            .schema()
            .resources
            .get(type_name)
            .map_or(&[], Vec::as_slice)
    }

    pub fn has_runtime(&self, operation: &str) -> bool {
        self.contract.has_runtime(operation)
    }

    pub fn runtime(&self, operation: &str) -> Availability {
        self.contract.runtime(operation)
    }
}

pub use kfc::{
    EnumValueDefinition, FieldDefinition, GameFiles, GameParser, KfcParser, ParserError,
};
pub use shroudforge_compatibility::Availability;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuntimePhase {
    #[default]
    Pregame,
    Ingame,
}

impl RuntimePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pregame => "pregame",
            Self::Ingame => "ingame",
        }
    }
}

/// Kiln layer: live progress observer for a startup asset pass (`kiln/abi/prepare_ahead.h`).
#[derive(Clone)]
pub struct PassProgress(Arc<dyn Fn(&str, &str, &str, u32, u32) + Send + Sync>);

impl PassProgress {
    pub fn new(f: impl Fn(&str, &str, &str, u32, u32) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn report(&self, stage: &str, mod_id: &str, mod_name: &str, current: u32, total: u32) {
        (self.0)(stage, mod_id, mod_name, current, total);
    }
}

impl std::fmt::Debug for PassProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PassProgress(..)")
    }
}

/// Kiln layer: cooperative cancellation check for a pre-start asset pass (`kiln/abi/prepare_ahead.h`).
#[derive(Clone)]
pub struct PassCancel(Arc<dyn Fn() -> bool + Send + Sync>);

impl PassCancel {
    pub fn new(f: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn is_canceled(&self) -> bool {
        (self.0)()
    }
}

impl std::fmt::Debug for PassCancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PassCancel(..)")
    }
}

/// Kiln layer: error returned when a pre-start asset pass stops cleanly on cancellation.
#[derive(Debug, Clone, Copy)]
pub struct PassCanceled;

impl std::fmt::Display for PassCanceled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("startup asset pass canceled")
    }
}

impl std::error::Error for PassCanceled {}

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// If true, it will ignore the cache and re-apply all mods.
    pub skip_cache: bool,
    /// If true, keep the asset writer enabled even when input fingerprints match.
    /// Used when a caller has explicitly restored the clean KFC baseline.
    pub force_patch: bool,
    /// If None, it will auto-detect based on the files within the game directory.
    pub is_server: Option<bool>,
    /// If true, mods may write typed resources back to the game asset container.
    pub patch: bool,
    /// If true, it will allow mods to use `io.export` to export files to the export directory.
    pub export: bool,
    /// If None, it will use the default export directory (`<game_dir>/shroudforge/exports`).
    pub export_dir: Option<PathBuf>,
    /// Execution phase. This changes availability, never the public API shape.
    pub phase: RuntimePhase,
    /// Kiln layer: notes every path a pregame pass's mods use through the export API, for the
    /// loader's record of the pass (`shroudforge_game_assets::prepared_stamp`). Read in the pregame
    /// phase only: runtime mods' exports while the game runs are not the pass's.
    pub export_touches: Option<shroudforge_game_assets::prepared_stamp::ExportTouches>,
    /// Kiln layer: the pregame pass's per-package change journal (`change_journal`), which the loader writes beside
    /// the record of the pass. Pregame only.
    pub change_journal: Option<change_journal::ChangeJournal>,
    /// Kiln layer: optional live per-mod progress observer (`kiln/abi/prepare_ahead.h`). Pregame only.
    pub pass_progress: Option<PassProgress>,
    /// Kiln layer: optional cooperative cancellation probe (`kiln/abi/prepare_ahead.h`). Pregame only.
    pub pass_cancel: Option<PassCancel>,
}

#[derive(Debug, Clone)]
pub struct RunArgs {
    pub file_name: String,
    /// The features to enable.
    pub options: RunOptions,
}

pub use lua::definitions::export_lua_definitions::export_lua_definitions;
pub use native_dlls::prepare_startup as prepare_native_dlls;
pub use runtime::IngameRuntime;
pub use startup::manage_asset_baseline::{
    backup_companion_file, create_working_kfc_backup, restore, working_baseline_is_incompatible,
};
// Kiln layer: whether the working baseline may go back over the game files, and its record.
pub use startup::manage_asset_baseline::{
    capture_working_baseline, live_pair_is_baseline, record_working_baseline, restore_checked,
};
pub use startup::verify_working_baseline::{Baseline, check_working_baseline, doubt_words};
pub use startup::run_startup_mods::{run, run_with_local_schema};
// Kiln layer: the per-package change journal of the pregame pass (Kiln's registry names packages from it)
pub use startup::kiln_change_journal as change_journal;
// Kiln layer: block-compressed textures of a pregame pass on several threads (lua/bindings/image/kiln_encode_in_strips.rs).
pub use env::kiln_encode_in_strips::{
    EncodeThreads, THREADS_VARIABLE as ENCODE_THREADS_VARIABLE, encode_threads, pregame_encode_threads,
    textures_encoded_in_strips,
};
// Kiln layer: the package a failed startup pass is pinned on.
pub use startup::name_failing_mod::{PregameModError, PregameModPanic};

#[cfg(test)]
use runtime::Lifecycle;
