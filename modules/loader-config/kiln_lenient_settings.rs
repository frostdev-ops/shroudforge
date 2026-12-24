//! Kiln layer: a settings file another ShroudForge wrote never stops the mods.
//!
//! Upstream checks `modloader-config.json` against this release's schema and fails on anything it does not know, so a
//! file left by a newer ShroudForge (1.9.0's `general.discordRichPresence`) failed every start and no mod loaded. Here
//! a key this release does not know is ignored, a value it cannot take counts as not set (the default), and a file that
//! is no JSON object counts as absent. Nothing of the player's file is lost: every write of it puts the ignored keys and
//! values back where this release did not set something of its own, and a file that is no JSON object is kept beside
//! the new one.

use crate::config::{read_loader_defaults, validate_document};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

/// The names of the settings files that are read and written this way.
const SETTINGS_FILES: [&str; 2] = ["modloader-config.json", "server-modloader-config.json"];
/// What this release already said it ignores, so an unchanged file does not log one line per start.
const SAID_FILE: &str = ".kiln-settings-ignored";

/// The settings schema, read and compiled once: a file with something unknown is sanitized at every read of it.
static SCHEMA: LazyLock<Result<(Value, jsonschema::Validator), String>> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(crate::documents::LOADER.schema)
        .map_err(|error| error.to_string())?;
    let validator = jsonschema::validator_for(&schema).map_err(|error| error.to_string())?;
    Ok((schema, validator))
});

/// Something of the file this release does not use.
#[derive(Debug, Clone, PartialEq)]
pub struct Ignored {
    /// Object keys from the document's root. A list counts as one value: the path ends at it.
    pub path: Vec<String>,
    /// What the file holds there.
    pub original: Value,
    /// What this release uses instead; `None`: nothing (the key is left out).
    pub used: Option<Value>,
}

/// `value` (the file over the defaults) as this release can take it, and what of it was ignored.
pub fn sanitize(root: &Path, mut value: Value) -> Result<(Value, Vec<Ignored>), String> {
    let document = crate::documents::LOADER;
    known_older_values(&mut value);
    if validate_document(root, document, &value).is_ok() {
        return Ok((value, Vec::new()));
    }
    let (schema, validator) = SCHEMA.as_ref().map_err(Clone::clone)?;
    let defaults = read_loader_defaults()?;
    let original = value.clone();
    drop_unknown_keys(schema, schema, &mut value);
    drop_unusable_hotkeys(&mut value, &defaults);
    // Each turn takes one unusable value out; the bound only guards against a schema that the defaults do not fit.
    for _ in 0..512 {
        let Some((path, missing)) = validator.iter_errors(&value).next().map(|error| {
            let missing = match &error.kind {
                jsonschema::error::ValidationErrorKind::Required { property } => {
                    property.as_str().map(str::to_owned)
                }
                _ => None,
            };
            (pointer_segments(error.instance_path.as_str()), missing)
        }) else {
            break;
        };
        replace_unusable(&mut value, &defaults, path, missing);
    }
    if validate_document(root, document, &value).is_err() {
        value = defaults;
    }
    let mut ignored = Vec::new();
    differences(&original, &value, &mut Vec::new(), &mut ignored);
    Ok((value, ignored))
}

/// Values an earlier ShroudForge wrote, which this release converts (upstream's own migrations do the same and write
/// them): they are known, so they are converted rather than ignored.
fn known_older_values(value: &mut Value) {
    let Some(modules) = value.get_mut("modules").and_then(Value::as_object_mut) else {
        return;
    };
    for settings in modules.values_mut() {
        if let Some(binding) = settings.get_mut("toggleKey")
            && let Some(replacement) = binding
                .as_u64()
                .and_then(|key| u16::try_from(key).ok())
                .and_then(shroudforge_hotkeys::legacy_virtual_key_binding)
        {
            *binding = Value::String(replacement);
        }
    }
    if let Some(wiki) = modules.get_mut("wiki").and_then(Value::as_object_mut)
        && let Some(minutes) = wiki.get("refreshIntervalMinutes").and_then(Value::as_u64)
        && minutes < 60
    {
        let minutes = if minutes == 5 { 1440 } else { 60 };
        wiki.insert("refreshIntervalMinutes".into(), Value::from(minutes));
    }
}

/// Follows `$ref`s into the same schema and picks the alternative of a `oneOf` that takes the value's type.
fn resolve<'a>(root: &'a Value, mut node: &'a Value, value: &Value) -> &'a Value {
    for _ in 0..16 {
        if let Some(reference) = node.get("$ref").and_then(Value::as_str)
            && let Some(target) = reference.strip_prefix('#').and_then(|p| root.pointer(p))
        {
            node = target;
            continue;
        }
        if let Some(choices) = node.get("oneOf").and_then(Value::as_array)
            && value.is_object()
            && let Some(object) = choices.iter().find(|choice| choice["type"] == "object")
        {
            node = object;
            continue;
        }
        break;
    }
    node
}

fn drop_unknown_keys(root: &Value, node: &Value, value: &mut Value) {
    let node = resolve(root, node, value);
    match value {
        Value::Object(object) => {
            let properties = node.get("properties").and_then(Value::as_object);
            let others = node.get("additionalProperties");
            object.retain(|key, _| {
                properties.is_some_and(|known| known.contains_key(key))
                    || others != Some(&Value::Bool(false))
            });
            for (key, item) in object.iter_mut() {
                let child = properties
                    .and_then(|known| known.get(key))
                    .or_else(|| others.filter(|others| others.is_object()));
                if let Some(child) = child {
                    drop_unknown_keys(root, child, item);
                }
            }
        }
        Value::Array(items) => {
            if let Some(child) = node.get("items") {
                for item in items {
                    drop_unknown_keys(root, child, item);
                }
            }
        }
        _ => {}
    }
}

/// The checks `validate_document` makes beyond the schema: hotkeys this release cannot take.
fn drop_unusable_hotkeys(value: &mut Value, defaults: &Value) {
    if let Some(modules) = value.get_mut("modules").and_then(Value::as_object_mut) {
        for (module, settings) in modules {
            let unusable = settings
                .get("toggleKey")
                .is_some_and(|binding| shroudforge_hotkeys::parse_value(binding).is_err());
            if unusable && let Some(settings) = settings.as_object_mut() {
                match defaults.pointer(&format!("/modules/{module}/toggleKey")) {
                    Some(default) => settings.insert("toggleKey".into(), default.clone()),
                    None => settings.remove("toggleKey"),
                };
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut count = 0;
    for group in ["confirm", "cancel"] {
        let Some(keys) = value
            .pointer_mut(&format!("/hotkeys/{group}"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        keys.retain(|key| {
            let Some(scancode) = key.get("scancode").and_then(Value::as_u64) else {
                return true; // the schema's own check
            };
            let usable = shroudforge_hotkeys::parse_hotkey(&format!("SDL:{scancode}")).is_ok()
                && count < 128
                && seen.insert(scancode);
            count += usize::from(usable);
            usable
        });
    }
}

fn pointer_segments(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn at<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, segment| match value {
        Value::Object(object) => object.get(segment),
        Value::Array(items) => items.get(segment.parse::<usize>().ok()?),
        _ => None,
    })
}

fn at_mut<'a>(value: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    path.iter().try_fold(value, |value, segment| match value {
        Value::Object(object) => object.get_mut(segment),
        Value::Array(items) => items.get_mut(segment.parse::<usize>().ok()?),
        _ => None,
    })
}

/// Makes the value at `path` usable: the default where there is one (never by a list position, which names another
/// element), else it goes. A required key that is missing comes from the defaults, or its object goes.
fn replace_unusable(value: &mut Value, defaults: &Value, mut path: Vec<String>, missing: Option<String>) {
    let in_list = |value: &Value, path: &[String]| {
        (0..path.len()).any(|end| at(value, &path[..end]).is_some_and(Value::is_array))
    };
    if let Some(key) = missing {
        let mut wanted = path.clone();
        wanted.push(key.clone());
        if !in_list(value, &wanted)
            && let Some(default) = at(defaults, &wanted).cloned()
            && let Some(object) = at_mut(value, &path).and_then(Value::as_object_mut)
        {
            object.insert(key, default);
            return;
        }
    }
    loop {
        if path.is_empty() {
            *value = defaults.clone();
            return;
        }
        if !in_list(value, &path)
            && let Some(default) = at(defaults, &path)
            && at(value, &path) != Some(default)
        {
            let default = default.clone();
            if let Some(target) = at_mut(value, &path) {
                *target = default;
                return;
            }
        }
        let last = path.pop().unwrap_or_default();
        match at_mut(value, &path) {
            Some(Value::Object(object)) => {
                if object.remove(&last).is_some() {
                    return;
                }
            }
            Some(Value::Array(items)) => {
                if let Some(index) = last.parse::<usize>().ok().filter(|index| *index < items.len()) {
                    items.remove(index);
                    return;
                }
            }
            _ => {}
        }
        // Nothing to take out here: the holder is what is unusable.
    }
}

/// What of `original` is not in `used`. Lists are compared whole.
fn differences(original: &Value, used: &Value, path: &mut Vec<String>, out: &mut Vec<Ignored>) {
    if original == used {
        return;
    }
    match (original, used) {
        (Value::Object(original), Value::Object(used)) => {
            for (key, item) in original {
                path.push(key.clone());
                match used.get(key) {
                    Some(other) => differences(item, other, path, out),
                    None => out.push(Ignored {
                        path: path.clone(),
                        original: item.clone(),
                        used: None,
                    }),
                }
                path.pop();
            }
        }
        _ => out.push(Ignored {
            path: path.clone(),
            original: original.clone(),
            used: Some(used.clone()),
        }),
    }
}

/// Puts back into `next` (about to be written) what reading the file ignored, wherever this release did not set
/// something of its own.
fn put_back(next: &mut Value, ignored: &[Ignored]) {
    for item in ignored {
        let Some((key, parents)) = item.path.split_last() else {
            continue; // the root itself: `differences` never names it for two objects
        };
        let Some(object) = at_mut(next, parents).and_then(Value::as_object_mut) else {
            continue;
        };
        match (&item.used, object.get_mut(key)) {
            (None, None) => {
                object.insert(key.clone(), item.original.clone());
            }
            (Some(used), Some(current)) if current == used => *current = item.original.clone(),
            // A list this release changed: the elements it left as they were keep what it ignored in them.
            (Some(Value::Array(used)), Some(Value::Array(current))) => {
                if let Value::Array(original) = &item.original
                    && original.len() == used.len()
                {
                    for element in current {
                        if let Some(index) = used.iter().position(|other| other == element) {
                            *element = original[index].clone();
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// A newer ShroudForge's named client setups point `paths.mods` into their own folder, written relative to the game
/// folder, and refuse the file when it is written any other way. This release writes it absolute at every start.
fn keep_profile_mods_path(next: &mut Value, file: &Value) {
    let Some(active) = file
        .pointer("/clientProfiles/active")
        .and_then(Value::as_str)
        .filter(|active| *active != "default")
    else {
        return;
    };
    let relative = format!("shroudforge/client-profiles/{active}/mods");
    if file.pointer("/paths/mods").and_then(Value::as_str) != Some(relative.as_str()) {
        return;
    }
    if let Some(written) = next.pointer_mut("/paths/mods")
        && written
            .as_str()
            .is_some_and(|path| path.replace('\\', "/").ends_with(&format!("/{relative}")))
    {
        *written = Value::String(relative);
    }
}

pub(crate) fn is_settings_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SETTINGS_FILES.contains(&name))
}

/// The JSON object a settings file holds, or `None` when it holds none.
pub(crate) fn parse_settings(bytes: &[u8]) -> Option<Value> {
    // A byte order mark is how some editors save UTF-8; it is no damage.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .filter(Value::is_object)
}

/// Keeps a settings file that is no JSON object beside the one that replaces it.
pub(crate) fn keep_broken(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("settings file without a name")?;
    let mut kept = path.with_file_name(format!("{name}.broken"));
    if fs::read(&kept).is_ok_and(|earlier| earlier != bytes) {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        kept = path.with_file_name(format!("{name}.broken-{seconds}"));
    }
    fs::write(&kept, bytes).map_err(|error| format!("{}: {error}", kept.display()))?;
    Ok(kept)
}

/// The value to write to the settings file at `path`, given what the file holds now.
pub(crate) fn for_writing(path: &Path, value: &Value) -> Result<Value, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(value.clone()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let Some(file) = parse_settings(&bytes) else {
        // It is replaced now, so it is kept first: no copy, no write.
        keep_broken(path, &bytes)?;
        return Ok(value.clone());
    };
    let merged = crate::read_loader_settings::over_defaults(Some(file.clone()))?;
    // The settings' own folder is <game>/shroudforge/config; only the message of a failed check would name the root.
    let (_, ignored) = sanitize(Path::new(""), merged)?;
    let mut next = value.clone();
    put_back(&mut next, &ignored);
    keep_profile_mods_path(&mut next, &file);
    Ok(next)
}

/// What a start has to say about the settings file.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The file is no JSON object: the defaults are used, and the file is kept under `kept`.
    Broken { kept: PathBuf },
    /// The keys (dotted) this release ignores, the first time it sees this set.
    Ignored { keys: Vec<String> },
}

fn dotted(path: &[String]) -> String {
    if path.is_empty() {
        "the whole file".into()
    } else {
        path.join(".")
    }
}

/// Looks at the settings file once, at a start, before anything writes it. A broken file is copied beside itself; an
/// ignored key is reported once per release and set of keys.
pub fn startup_notice(root: &Path, release: &str) -> Result<Option<Notice>, String> {
    let path = crate::paths::loader_config(root);
    let said = path.with_file_name(SAID_FILE);
    if !path.is_file() {
        let _ = fs::remove_file(said);
        return Ok(None);
    }
    let _lock = crate::config::installation_lock(root)?;
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let Some(file) = parse_settings(&bytes) else {
        return Ok(Some(Notice::Broken {
            kept: keep_broken(&path, &bytes)?,
        }));
    };
    let merged = crate::read_loader_settings::over_defaults(Some(file))?;
    let (_, ignored) = sanitize(root, merged)?;
    // A newer release's own sections that need no check (`clientProfiles`) are not listed: nothing refuses them.
    if ignored.is_empty() {
        let _ = fs::remove_file(said);
        return Ok(None);
    }
    let mut keys: Vec<String> = ignored.iter().map(|item| dotted(&item.path)).collect();
    keys.sort(); // the set, whatever order the file has them in
    let line = format!("{release}\n{}\n", keys.join("\n"));
    if fs::read_to_string(&said).is_ok_and(|earlier| earlier == line) {
        return Ok(None);
    }
    // Not being able to remember it only means the line comes again.
    let _ = fs::write(&said, line);
    Ok(Some(Notice::Ignored { keys }))
}

#[cfg(test)]
#[path = "kiln_lenient_settings_tests.rs"]
mod tests;
