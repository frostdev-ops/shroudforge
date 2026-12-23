use std::rc::Rc;

use mod_loader::{Capability, Mod, ModManifest};
use tracing::debug;

use crate::{
    env::{AppFeatures, AppState},
    lua::{FunctionArgs, LuaVM},
    runner::state::{RunnerLocalState, RunnerState},
};

pub(crate) use super::require_mod as state;

pub struct LuaModRunner {
    pub(crate) lua: LuaVM,
    state: Rc<RunnerState>,
}

impl LuaModRunner {
    /// The job has its own globals while retaining the real mod's bound APIs.
    pub(crate) fn diagnostic_environment(&self, mod_id: &str) -> mlua::Result<mlua::Table> {
        let source = self.state.environment(mod_id).ok_or_else(|| {
            mlua::Error::runtime(format!("diagnostic API owner is not loaded: {mod_id}"))
        })?;
        let env = self.lua.create_table()?;
        for entry in source.pairs::<mlua::Value, mlua::Value>() {
            let (key, value) = entry?;
            if key
                .as_string()
                .is_some_and(|name| name.as_bytes().as_ref() == b"_G")
            {
                continue;
            }
            env.raw_set(key, value)?;
        }
        env.raw_set("_G", env.clone())?;
        Ok(env)
    }

    pub fn new(context: AppState) -> mlua::Result<Self> {
        let lua = LuaVM::new()?;
        let state = Rc::new(RunnerState::default());

        lua.set_app_data(context);

        Ok(Self { lua, state })
    }

    /// Kiln layer: an error names the package whose entrypoint raised it (`PregameModError`), so the
    /// loader can run the pass once more without that package. Its text is the Lua error's, as before.
    /// A panic in an entrypoint goes on, naming the package (`PregameModPanic`).
    pub fn run(&self) -> Result<(), crate::PregameModError> {
        let app_state = self.lua.app_data_ref::<AppState>().unwrap();
        let runnable: Vec<(String, String, String)> = self
            .state
            .mods()
            .values()
            .filter(|r#mod| {
                // Runtime mods may export files during play. Export permission does
                // not make their entrypoints safe to execute during asset preparation.
                if !r#mod.info().requires_pregame() {
                    return false;
                }
                let has_patch_capability = r#mod.info().capabilities.contains(&Capability::Patch);
                let has_export_capability = r#mod.info().capabilities.contains(&Capability::Export);
                has_patch_capability && app_state.has_feature(AppFeatures::PATCH)
                    || has_export_capability && app_state.has_feature(AppFeatures::EXPORT)
            })
            .map(|r#mod| {
                let info = r#mod.info();
                (info.id.clone(), info.name.clone(), info.version.to_string())
            })
            .collect();
        let total = runnable.len() as u32;

        for (index, (mod_id, mod_name, mod_version)) in runnable.into_iter().enumerate() {
            if app_state.pass_canceled() {
                return Err(crate::PregameModError::canceled());
            }

            debug!(
                mod_id = %mod_id,
                mod_name = %mod_name,
                "Running mod",
            );

            // a Rust panic in it goes on to the loader with the package's name (`PregameModPanic`)
            if let Some(progress) = app_state.pass_progress() {
                progress.report("mod", &mod_id, &mod_name, (index + 1) as u32, total);
            }
            // Kiln layer: what the pass is asked to change while this entrypoint runs is this package's
            let journal = app_state.change_journal().cloned();
            if let Some(journal) = &journal {
                journal.begin(&mod_id, Some(mod_version));
            }
            let ran = crate::PregameModPanic::name_package(&mod_id, &mod_name, || {
                self.state.require_mod(&mod_id, &self.lua)
            });
            if let Some(journal) = &journal {
                let registry = app_state.type_registry().clone();
                journal.end_with(
                    || self.journal_snapshots(&app_state),
                    |id| app_state.reader().ok()?.read_resource(id).ok().flatten(),
                    |id, bytes| {
                        let r#type = kfc::kfc_format::type_for_resource(&registry, id)?;
                        kfc::resource::value::Value::from_bytes(&registry, r#type, bytes).ok()
                    },
                );
            }
            ran.map_err(|error| crate::PregameModError::new(&mod_id, error))?;
        }

        Ok(())
    }

    /// Kiln layer: the change journal's look at the pass: every cached resource, each one the pass edited (a record whose
    /// value is replaced or written) encoded only when the journal takes it, as it stops inside a package when its time is
    /// up.
    pub(crate) fn journal_snapshots<'a>(&'a self, app_state: &'a AppState) -> impl Iterator<Item = crate::change_journal::Snapshot> + 'a {
        app_state.get_cached_resources().into_iter().filter(|r| r.source_name() != "loaded-runtime").map(move |r| {
            crate::change_journal::Snapshot {
                id: r.resource_id,
                now: self.journal_encode(app_state, &r),
                created: r.source_name() == "asset-transaction",
            }
        })
    }

    /// Kiln layer: the resources the commit will write, each with its encoding for when the journal asks (its end of the
    /// pass, after it stopped comparing).
    pub(crate) fn journal_edited<'a>(
        &'a self,
        app_state: &'a AppState,
    ) -> impl Iterator<Item = (kfc::guid::ResourceId, impl FnOnce() -> Option<Vec<u8>> + 'a)> + 'a {
        app_state.get_cached_resources().into_iter().filter(|r| r.edited()).map(move |r| {
            (r.resource_id, move || self.journal_encode(app_state, &r).map(|(_, bytes)| bytes))
        })
    }

    /// Kiln layer: an edited resource as the commit would encode it now (`ResourceInfo::apply`, no Lua runs); None: not
    /// edited, or it cannot be encoded (the commit fails on it too).
    fn journal_encode(
        &self,
        app_state: &AppState,
        r: &crate::session::ResourceInfo,
    ) -> Option<(kfc::resource::value::Value, Vec<u8>)> {
        let registry = app_state.type_registry();
        let value = r.apply(&self.lua).ok()??;
        let r#type = kfc::kfc_format::type_for_resource(registry, &r.resource_id)?;
        let mut bytes = Vec::new();
        value.write_into(registry, r#type, &mut bytes).ok()?;
        Some((value, bytes))
    }

    pub(crate) fn runtime_mod_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for r#mod in self.state.mods().values() {
            if !r#mod
                .info()
                .capabilities
                .iter()
                .any(|capability| capability.requires_runtime())
            {
                continue;
            }
            ids.push(r#mod.info().id.clone());
        }
        ids
    }

    pub(crate) fn load_runtime_module(&self, id: &str) -> mlua::Result<crate::lua::LuaValue> {
        self.state.require_mod(id, &self.lua)
    }

    pub fn setup<'a>(&self, mods: impl IntoIterator<Item = &'a Mod>) -> mlua::Result<()> {
        for r#mod in mods {
            tracing::debug!(target: "shroudforge::runtime", stage = "runner-setup",
                mod_id = %r#mod.info().id, "Preparing runtime mod environment");
            self.setup_mod(r#mod)?;
            tracing::debug!(target: "shroudforge::runtime", stage = "runner-setup",
                mod_id = %r#mod.info().id, "Runtime mod environment ready");
        }

        Ok(())
    }

    fn setup_mod(&self, r#mod: &Mod) -> mlua::Result<()> {
        let env = self.create_mod_environment(r#mod.info())?;

        crate::env::register(&self.lua, &env, r#mod)?;

        self.state.add_mod(r#mod.clone(), env);

        Ok(())
    }

    fn create_mod_environment(&self, mod_info: &ModManifest) -> mlua::Result<mlua::Table> {
        let env = self.lua.create_base_environment()?;
        let local_state = RunnerLocalState::new(&mod_info.id, self.state.clone());

        env.raw_set(
            "require",
            self.lua.create_function(move |lua, args: FunctionArgs| {
                let id = args.get::<String>(0)?;

                local_state.require(&id, lua)
            })?,
        )?;

        Ok(env)
    }
}
