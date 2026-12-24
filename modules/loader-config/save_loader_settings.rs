use crate::config::*;
use serde_json::Value;
use std::{fs, path::Path};

pub fn update_loader(
    root: &Path,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    let path = document_path(root, crate::documents::LOADER);
    fs::create_dir_all(path.parent().unwrap()).map_err(|error| error.to_string())?;
    let _lock = installation_lock(root)?;
    crate::kiln_settings::keep_broken(&path)?; // Kiln layer: a file that is no JSON object
    write_update(root, &path, read_loader_unvalidated(root)?, update)
}

pub fn update_loader_file(
    root: &Path,
    path: &Path,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    fs::create_dir_all(path.parent().ok_or("missing config parent")?)
        .map_err(|error| error.to_string())?;
    let _lock = installation_lock(root)?;
    write_update(root, path, read_loader_file_unvalidated(path)?, update)
}

/// Kiln layer: writes `file`, a settings file's content over the defaults, with `update`'s changes. `update` sees what
/// this release can take of it; the rest stays in the file (kiln_lenient_settings.rs).
fn write_update(
    root: &Path,
    path: &Path,
    file: Value,
    update: impl FnOnce(&mut Value) -> Result<(), String>,
) -> Result<(), String> {
    let read = crate::kiln_settings::sanitize(root, file.clone())?;
    let mut value = read.clone();
    update(&mut value)?;
    validate_document(root, crate::documents::LOADER, &value)?;
    crate::kiln_settings::keep(&file, &read, &mut value);
    write_json(path, &value)
}
