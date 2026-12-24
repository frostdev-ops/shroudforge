use crate::config::update_loader;
use serde_json::Value;
use std::path::Path;

pub fn initialize_loader_config(root: &Path) -> Result<(), String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("could not resolve game installation root: {error}"))?;
    update_loader(&root, |config| {
        for key in [
            "mods", "state", "logs", "cache", "exports", "updates", "ui", "runtime",
        ] {
            let path = config
                .pointer(&format!("/paths/{key}"))
                .cloned()
                .ok_or_else(|| format!("missing storage path setting: {key}"))?;
            let resolved = match path {
                Value::Null => crate::paths::default_directory(&root, key)
                    .ok_or_else(|| format!("unknown storage path: {key}"))?,
                // Kiln layer: a folder named from the game folder stays written so (every reader joins the two): a
                // newer ShroudForge refuses its client setups' mods folder written any other way
                Value::String(_) => continue,
                _ => return Err(format!("invalid storage path setting: {key}")),
            };
            config["paths"][key] = Value::String(resolved.to_string_lossy().into_owned());
        }
        Ok(())
    })
}
