use serde_json::Value;
use std::path::Path;

pub fn migrate_legacy_toggle_key_settings(root: &Path) -> Result<bool, String> {
    let _lock = crate::config::installation_lock(root)?;
    let path = crate::config::document_path(root, crate::documents::LOADER);
    let mut settings = crate::config::read_loader_unvalidated(root)?;
    let Some(modules) = settings.get_mut("modules").and_then(Value::as_object_mut) else {
        return Ok(false);
    };

    let mut changed = false;
    for settings in modules.values_mut() {
        let Some(binding) = settings.get_mut("toggleKey") else {
            continue;
        };
        if !binding.is_number() {
            continue;
        }
        // Kiln layer: a number that is no key counts as not set (kiln_lenient_settings.rs), it is no error
        let Some(replacement) = binding
            .as_u64()
            .and_then(|key| u16::try_from(key).ok())
            .and_then(shroudforge_hotkeys::legacy_virtual_key_binding)
        else {
            continue;
        };
        *binding = Value::String(replacement);
        changed = true;
    }

    if !changed {
        return Ok(false);
    }
    // Kiln layer: not checked, so what a newer ShroudForge wrote stays in the file (kiln_lenient_settings.rs)
    crate::config::write_json(&path, &settings)?;
    Ok(true)
}
