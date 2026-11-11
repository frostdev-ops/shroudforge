// SPDX-License-Identifier: MIT
//! Kiln layer: this ShroudForge version's own verdict on mod packages.
//!
//! Kiln reads and edits mod packages itself (its launcher and its in-game
//! Mods page). It has to refuse what the running ShroudForge refuses and read
//! a setting as ShroudForge reads it, for every ShroudForge version it hosts.
//! This test runs a case file in the format of Kiln's
//! `schema/fixtures/shroudforge/cases.json` through the real reader, the one
//! the runtime and the Modloader window use, and writes one result per case:
//!
//! ```text
//! KILN_SF_ORACLE_CASES=<cases.json> KILN_SF_ORACLE_OUT=<results.json> \
//!   cargo xwin test -p shroudforge-package --test kiln_settings_oracle --target x86_64-pc-windows-msvc
//! ```
//!
//! (Wine as the runner; both paths as Wine sees them.) Without the two
//! variables the test does nothing, so an ordinary test run is unaffected.
//!
//! Of a case it uses `name`, `mod` (the content of mod.json), `extended` (the
//! text of extended.mod.json; absent or null for a package without one),
//! `extendedLatin1` (that text, to be written as Latin-1 bytes) and `edits`,
//! applied in order: `{"setting", "value"}` is accepted when ShroudForge's
//! validation takes the value and ShroudForge still reads the package with the
//! value stored; `{"enabled"}` when it reads the package with the switch set.
//! A refused edit is not stored. A whole number for a fractional setting is
//! stored with its fraction, as a careful writer stores it (ShroudForge types
//! a number by its token: `2` in the file would make the setting an integer).
//! `expect` (the file's text after the host's own edits) is read as well and
//! reported under `expectRead`: it shows what ShroudForge makes of the file
//! the host wrote.
//!
//! ShroudForge requires `schemaVersion` and `enabled` in extended.mod.json. A
//! case file written for another reader may leave them out; the package is
//! then refused as it stands, which says nothing about its settings. Such a
//! case gets a second reading under `completed`, with the missing ones of the
//! two added (`schemaVersion` 1, `enabled` false).

use serde_json::{Value, json};
use shroudforge_package::config::{read_manifest_path, validate_settings};
use std::{env, fs, path::Path};

#[test]
fn shroudforge_reads_the_cases_of_a_host() {
    let (Some(cases), Some(output)) = (
        env::var_os("KILN_SF_ORACLE_CASES"),
        env::var_os("KILN_SF_ORACLE_OUT"),
    ) else {
        return;
    };
    let document: Value =
        serde_json::from_slice(&fs::read(&cases).expect("the case file")).expect("the case file is JSON");
    let root = env::temp_dir().join(format!(
        "shroudforge-oracle-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut results = Vec::new();
    for (index, case) in document["cases"]
        .as_array()
        .expect("cases is a list")
        .iter()
        .enumerate()
    {
        // The folder is named after the mod, as an installed package is.
        let folder = case["mod"]["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
            .map_or_else(|| format!("case-{index}"), str::to_owned);
        let package = root.join(format!("{index}")).join("mods").join(folder);
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("mod.json"),
            serde_json::to_vec_pretty(&case["mod"]).unwrap(),
        )
        .unwrap();
        let extended = case["extended"]
            .as_str()
            .map(|text| text.as_bytes().to_vec())
            .or_else(|| {
                case["extendedLatin1"].as_str().map(|text| {
                    text.chars()
                        .map(|c| u8::try_from(u32::from(c)).expect("extendedLatin1 holds Latin-1 only"))
                        .collect()
                })
            });
        let extension = package.join("extended.mod.json");
        if let Some(bytes) = &extended {
            fs::write(&extension, bytes).unwrap();
        }

        let game = root.join(format!("{index}"));
        let mut result = read(&game, &package, case);
        result["name"] = case["name"].clone();
        // Reading may write: ShroudForge gives an EML package its extension file.
        result["fileAfterRead"] = match (&extended, fs::read(&extension).ok()) {
            (Some(before), Some(after)) if *before == after => json!("unchanged"),
            (None, None) => json!("none"),
            (_, Some(after)) => json!({ "written": String::from_utf8_lossy(&after) }),
            (Some(_), None) => json!("removed"),
        };
        if result["accepted"] == false
            && let Some(completed) = extended
                .as_deref()
                .and_then(|bytes| read_completed(&game, &package, bytes, case))
        {
            result["completed"] = completed;
        }
        if let Some(expect) = case["expect"].as_str() {
            fs::write(&extension, expect).unwrap();
            let no_edits = json!({});
            let mut read_back = read(&game, &package, &no_edits);
            if read_back["accepted"] == false
                && let Some(completed) =
                    read_completed(&game, &package, expect.as_bytes(), &no_edits)
            {
                read_back["completed"] = completed;
            }
            result["expectRead"] = read_back;
        }
        results.push(result);
    }
    let _ = fs::remove_dir_all(&root);
    fs::write(
        &output,
        serde_json::to_vec_pretty(&json!({ "results": results })).unwrap(),
    )
    .expect("the result file");
}

/// The second reading: the file with the required fields it lacks. `None`
/// when it is not JSON or lacks neither.
fn read_completed(game: &Path, package: &Path, bytes: &[u8], case: &Value) -> Option<Value> {
    let Ok(Value::Object(mut document)) = serde_json::from_slice::<Value>(bytes) else {
        return None;
    };
    let mut added = Vec::new();
    for (field, value) in [("schemaVersion", json!(1)), ("enabled", json!(false))] {
        if !document.contains_key(field) {
            document.insert(field.to_owned(), value);
            added.push(field);
        }
    }
    if added.is_empty() {
        return None;
    }
    fs::write(
        package.join("extended.mod.json"),
        serde_json::to_vec_pretty(&document).unwrap(),
    )
    .unwrap();
    let mut completed = read(game, package, case);
    completed["added"] = json!(added);
    Some(completed)
}

/// A whole number becomes a fractional one where ShroudForge reads fractions:
/// a `number` setting, or a list whose choices are fractional.
fn as_a_careful_writer_stores(setting: &Value, value: &Value) -> Value {
    let fraction = |value: &Value| match value.as_i64() {
        Some(whole) => json!(whole as f64),
        None => value.clone(),
    };
    let fractional_choices = setting["options"]
        .as_array()
        .is_some_and(|options| options.iter().any(|option| option["value"].is_f64()));
    match value {
        Value::Number(_) if setting["type"] == "number" => fraction(value),
        Value::Array(members) if fractional_choices => members.iter().map(fraction).collect(),
        _ => value.clone(),
    }
}

/// What ShroudForge makes of the package as it is on disk now, and of the
/// case's edits on top of it.
fn read(game: &Path, package: &Path, case: &Value) -> Value {
    let mut manifest = match read_manifest_path(game, package) {
        Ok(manifest) => manifest,
        Err(error) => return json!({ "accepted": false, "error": error }),
    };
    let mut result = json!({
        "accepted": true,
        "enabled": manifest.enabled,
        "target": manifest.target,
        "values": manifest.setting_values,
        "settings": manifest.settings,
        "groups": manifest.groups,
    });
    let extension = package.join("extended.mod.json");
    let Some(mut document) = fs::read(&extension)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return result;
    };
    let mut edits = Vec::new();
    for edit in case["edits"].as_array().into_iter().flatten() {
        let before = document.clone();
        let mut verdict = json!({});
        if let Some(setting) = edit["setting"].as_str() {
            verdict["setting"] = json!(setting);
            verdict["value"] = edit["value"].clone();
            if let Err(error) =
                validate_settings(&manifest.settings, &json!({ setting: edit["value"] }))
            {
                verdict["accepted"] = json!(false);
                verdict["error"] = json!(error);
                edits.push(verdict);
                continue;
            }
            let definition = serde_json::to_value(
                manifest.settings.iter().find(|definition| definition.key == setting),
            )
            .unwrap_or_default();
            let value = as_a_careful_writer_stores(&definition, &edit["value"]);
            verdict["stored"] = value.clone();
            // As ShroudForge's own save does: the value of a setting object, or the shorthand itself.
            let stored = &mut document["settings"][setting];
            if stored.is_object() {
                stored["value"] = value;
            } else {
                *stored = value;
            }
        } else if edit["enabled"].is_boolean() {
            verdict["enabled"] = edit["enabled"].clone();
            document["enabled"] = edit["enabled"].clone();
        } else {
            continue;
        }
        fs::write(&extension, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
        match read_manifest_path(game, package) {
            Ok(read) => {
                manifest = read;
                verdict["accepted"] = json!(true);
            }
            Err(error) => {
                verdict["accepted"] = json!(false);
                verdict["error"] = json!(error);
                verdict["refusedWhen"] = json!("the package is read with the value stored");
                document = before;
                fs::write(&extension, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
            }
        }
        edits.push(verdict);
    }
    result["edits"] = json!(edits);
    result["valuesAfterEdits"] = manifest.setting_values.clone();
    result["enabledAfterEdits"] = json!(manifest.enabled);
    result
}
