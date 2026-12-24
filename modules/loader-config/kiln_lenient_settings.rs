//! Kiln layer: a settings file another ShroudForge wrote never stops the mods.
//!
//! Upstream checks `modloader-config.json` against this release's schema and fails on anything it does not know, so a
//! file left by a newer ShroudForge (1.9.0's `general.discordRichPresence`) failed every start and no mod loaded. Here
//! a key this release does not know is ignored, a value it cannot take counts as not set (the default), and a file that
//! is no JSON object counts as absent. Nothing of the player's file is lost: a write (`update_loader`) changes in the
//! file only what this release changed, and a file that is no JSON object is kept beside the new one.

use crate::config::{read_loader_defaults, read_loader_unvalidated, validate_document};
use crate::documents::LOADER;
use jsonschema::{ValidationError, error::ValidationErrorKind};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

/// What this release already said it ignores, so an unchanged file does not log one line per start.
const SAID_FILE: &str = ".kiln-settings-ignored";

/// The settings schema, compiled once: a file with something unknown is sanitized at every read of it.
static SCHEMA: LazyLock<Result<jsonschema::Validator, String>> = LazyLock::new(|| {
    let schema = serde_json::from_str(LOADER.schema).map_err(|error| error.to_string())?;
    jsonschema::validator_for(&schema).map_err(|error| error.to_string())
});

/// `value` (the file over the defaults) as this release can take it: a key it does not know goes, and a value it cannot
/// take becomes the default.
pub(crate) fn sanitize(root: &Path, mut value: Value) -> Result<Value, String> {
    if validate_document(root, LOADER, &value).is_ok() {
        return Ok(value);
    }
    let schema = SCHEMA.as_ref().map_err(Clone::clone)?;
    let defaults = read_loader_defaults()?;
    // Each turn takes something out; the bound only guards against a schema that the defaults do not fit.
    for _ in 0..512 {
        let Some((path, unknown)) = schema.iter_errors(&value).next().map(unusable) else {
            break;
        };
        match value.pointer_mut(&path) {
            Some(Value::Object(object)) if !unknown.is_empty() => {
                object.retain(|key, _| !unknown.contains(key));
            }
            _ => take_out(&mut value, &defaults, &path),
        }
    }
    drop_unusable_hotkeys(&mut value, &defaults);
    let usable = validate_document(root, LOADER, &value).is_ok();
    Ok(if usable { value } else { defaults })
}

/// The JSON pointer an error is about, and the unknown keys there if that is the error. In a choice (`null` or an
/// object) it is the error of the choice for this kind of value.
fn unusable(error: ValidationError<'_>) -> (String, Vec<String>) {
    let path = error.instance_path.as_str().to_owned();
    match error.kind {
        ValidationErrorKind::AdditionalProperties { unexpected } => (path, unexpected),
        ValidationErrorKind::OneOfNotValid { context } => context
            .into_iter()
            .find(|errors| {
                !errors.iter().any(|error| {
                    matches!(error.kind, ValidationErrorKind::Type { .. })
                        && error.instance_path.as_str() == path
                })
            })
            .and_then(|errors| errors.into_iter().next())
            .map_or((path, Vec::new()), unusable),
        _ => (path, Vec::new()),
    }
}

/// Puts the default in the place of what `path` names, or takes it out where there is none.
fn take_out(value: &mut Value, defaults: &Value, path: &str) {
    // An element of a list goes as a whole: its position names another element in the defaults.
    for (at, _) in path.match_indices('/') {
        if let Some(Value::Array(items)) = value.pointer_mut(&path[..at]) {
            let index = path[at + 1..].split('/').next().and_then(|index| index.parse().ok());
            if let Some(index) = index.filter(|index: &usize| *index < items.len()) {
                items.remove(index);
            }
            return;
        }
    }
    if let (Some(current), Some(default)) = (value.pointer_mut(path), defaults.pointer(path))
        && current != default
    {
        current.clone_from(default);
    } else if let Some((holder, key)) = path.rsplit_once('/')
        && let Some(object) = value.pointer_mut(holder).and_then(Value::as_object_mut)
    {
        object.remove(&key.replace("~1", "/").replace("~0", "~"));
    }
}

/// The checks `validate_document` makes beyond the schema: hotkeys this release cannot take.
fn drop_unusable_hotkeys(value: &mut Value, defaults: &Value) {
    if let Some(modules) = value.get_mut("modules").and_then(Value::as_object_mut) {
        for (module, settings) in modules {
            if settings.get("toggleKey").is_some_and(|key| shroudforge_hotkeys::parse_value(key).is_err())
                && let Some(settings) = settings.as_object_mut()
            {
                match defaults.pointer(&format!("/modules/{module}/toggleKey")) {
                    Some(default) => settings.insert("toggleKey".into(), default.clone()),
                    None => settings.remove("toggleKey"),
                };
            }
        }
    }
    let mut seen = BTreeSet::new();
    for group in ["/hotkeys/confirm", "/hotkeys/cancel"] {
        if let Some(keys) = value.pointer_mut(group).and_then(Value::as_array_mut) {
            keys.retain(|key| {
                key["scancode"].as_u64().is_some_and(|code| {
                    shroudforge_hotkeys::parse_hotkey(&format!("SDL:{code}")).is_ok()
                        && seen.len() < 128
                        && seen.insert(code)
                })
            });
        }
    }
}

/// Makes `next` (about to be written) keep what `file` holds wherever this release changed nothing. `read` is what it
/// read of the file ([`sanitize`]) and `next` is that with its changes.
pub(crate) fn keep(file: &Value, read: &Value, next: &mut Value) {
    if next == read {
        next.clone_from(file);
        return;
    }
    match (file, read, next) {
        (Value::Object(file), Value::Object(read), Value::Object(next)) => {
            for (key, item) in file {
                match (read.get(key), next.get_mut(key)) {
                    (Some(read), Some(next)) => keep(item, read, next),
                    (None, None) => {
                        next.insert(key.clone(), item.clone());
                    }
                    _ => {} // this release took it out, or set its own
                }
            }
        }
        // What it read of a list is the same elements in the same order, without those it cannot take.
        (Value::Array(items), Value::Array(known), Value::Array(next)) if part_of(read, file) => {
            let mut known = known.iter().peekable();
            for item in items {
                match known.next_if(|known| part_of(known, item)) {
                    Some(known) => {
                        if let Some(same) = next.iter_mut().find(|next| *next == known) {
                            same.clone_from(item);
                        }
                    }
                    None => next.push(item.clone()),
                }
            }
        }
        _ => {}
    }
}

/// Whether `read` is `file` without some of its keys and list elements.
fn part_of(read: &Value, file: &Value) -> bool {
    match (read, file) {
        (Value::Object(read), Value::Object(file)) => read
            .iter()
            .all(|(key, item)| file.get(key).is_some_and(|file| part_of(item, file))),
        (Value::Array(read), Value::Array(file)) => {
            let mut file = file.iter();
            read.iter().all(|item| file.any(|file| part_of(item, file)))
        }
        _ => read == file,
    }
}

/// The JSON object a settings file holds, or `None` when it holds none.
pub(crate) fn parse_settings(bytes: &[u8]) -> Option<Value> {
    // A byte order mark is how some editors save UTF-8 (Windows PowerShell's `-Encoding UTF8`); it is no damage.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .filter(Value::is_object)
}

/// Copies a settings file that is no JSON object beside itself, before anything replaces it: no copy, no write.
/// Returns the copy; `None` when there is nothing to keep. An earlier copy of another file stays.
pub(crate) fn keep_broken(path: &Path) -> Result<Option<PathBuf>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) if parse_settings(&bytes).is_none() => bytes,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let mut kept = path.with_extension("json.broken");
    match fs::read(&kept) {
        Ok(earlier) if earlier == bytes => return Ok(Some(kept)),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        _ => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            kept = path.with_extension(format!("json.broken-{}", now.as_secs()));
        }
    }
    fs::write(&kept, bytes).map_err(|error| format!("{}: {error}", kept.display()))?;
    Ok(Some(kept))
}

/// What a start has to say about the settings file.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The file is no JSON object: the defaults are used, and the file is kept under `kept`.
    Broken { kept: PathBuf },
    /// The keys (dotted) this release ignores, the first time it sees this set.
    Ignored { keys: Vec<String> },
}

/// The dotted names of what `file` holds and `read` does not. A list is named as a whole.
fn ignored(file: &Value, read: Option<&Value>, name: &str, keys: &mut Vec<String>) {
    match (file, read) {
        (file, Some(read)) if file == read => {}
        (Value::Object(file), Some(Value::Object(read))) => {
            for (key, item) in file {
                let dot = if name.is_empty() { "" } else { "." };
                ignored(item, read.get(key), &format!("{name}{dot}{key}"), keys);
            }
        }
        _ => keys.push(name.to_owned()),
    }
}

/// Looks at the settings file once, at the game's start, before the start writes it. A broken file is copied beside
/// itself; ignored keys are reported once per release and set of keys.
pub fn startup_notice(root: &Path, release: &str) -> Result<Option<Notice>, String> {
    let path = crate::paths::loader_config(root);
    let _lock = crate::config::installation_lock(root)?;
    if let Some(kept) = keep_broken(&path)? {
        return Ok(Some(Notice::Broken { kept }));
    }
    let file = read_loader_unvalidated(root)?;
    let mut keys = Vec::new();
    // A newer release's own sections that need no check (`clientProfiles`) are not listed: nothing refuses them.
    ignored(&file, Some(&sanitize(root, file.clone())?), "", &mut keys);
    keys.sort(); // the set, whatever order the file has them in
    let said = path.with_file_name(SAID_FILE);
    let line = format!("{release}\n{}\n", keys.join("\n"));
    if keys.is_empty() {
        let _ = fs::remove_file(said);
    } else if fs::read_to_string(&said).ok().as_ref() != Some(&line) {
        // Not being able to remember it only means the line comes again.
        let _ = fs::write(&said, line);
        return Ok(Some(Notice::Ignored { keys }));
    }
    Ok(None)
}

#[cfg(test)]
#[path = "kiln_lenient_settings_tests.rs"]
mod tests;
