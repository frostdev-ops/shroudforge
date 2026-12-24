// SPDX-License-Identifier: MIT
//! Kiln layer: tests of kiln_lenient_settings.rs.

use super::*;
use crate::config::{initialize_loader_config, read_loader, read_loader_file, update_loader};
use serde_json::json;
use std::fs;

/// The settings file ShroudForge 1.9.0 writes (its `loader.default.json`).
const NEWER: &str = include_str!("testdata/kiln_settings_from_1.9.0.json");

fn game() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("shroudforge/config")).unwrap();
    root
}

fn file(root: &Path) -> PathBuf {
    crate::paths::loader_config(root)
}

fn put(root: &Path, value: &Value) {
    fs::write(file(root), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn on_disk(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(file(root)).unwrap()).unwrap()
}

fn current() -> Value {
    read_loader_defaults().unwrap()
}

/// The names of what a read of the file on disk ignores.
fn ignored_keys(root: &Path) -> Vec<String> {
    let used = read_loader(root).unwrap();
    validate_document(root, LOADER, &used).unwrap();
    let mut keys = Vec::new();
    ignored(&read_loader_unvalidated(root).unwrap(), Some(&used), "", &mut keys);
    keys.sort();
    keys
}

#[test]
fn the_defaults_of_this_release_are_taken_whole() {
    let root = game();
    put(root.path(), &current());
    assert_eq!(ignored_keys(root.path()), Vec::<String>::new());
}

/// What a player who tried 1.9.0 came back with: every start failed on `general.discordRichPresence`.
#[test]
fn the_settings_of_a_newer_release_are_read_and_stay_in_the_file() {
    let root = game();
    let mut newer: Value = serde_json::from_str(NEWER).unwrap();
    assert_eq!(newer["general"]["discordRichPresence"], true, "the fixture is 1.9.0's");
    newer["general"]["discordRichPresence"] = json!(false);
    newer["general"]["zoomPercent"] = json!(90);
    newer["modules"]["sentry"]["consentVersion"] = json!(2);
    newer["modules"]["updates"]["automatic"]["serverService"] = json!("enshrouded");
    put(root.path(), &newer);
    assert!(validate_document(root.path(), LOADER, &newer).is_err(), "upstream refuses it");

    let read = read_loader(root.path()).unwrap();
    assert_eq!(read["general"]["zoomPercent"], 90);
    assert!(read["general"].get("discordRichPresence").is_none(), "{read}");
    assert_eq!(read["modules"]["sentry"]["consentVersion"], 0, "a consent this release does not know is none");

    // the write of every start
    initialize_loader_config(root.path()).unwrap();
    let written = on_disk(root.path());
    assert_eq!(written["general"]["discordRichPresence"], false);
    assert_eq!(written["general"]["zoomPercent"], 90);
    assert_eq!(written["modules"]["sentry"]["consentVersion"], 2);
    assert_eq!(written["modules"]["updates"]["automatic"]["serverService"], "enshrouded");
    assert_eq!(written["clientProfiles"], newer["clientProfiles"]);
    // every value of it, but the storage folders that were not set
    fn stays(file: &Value, written: &Value, at: &str) {
        match file {
            Value::Object(file) => file.iter().for_each(|(key, item)| stays(item, &written[key], &format!("{at}/{key}"))),
            _ => assert!(written == file || at.starts_with("/paths/"), "{at}: {file} became {written}"),
        }
    }
    stays(&newer, &written, "");
    // and nothing piles up over the next ones
    initialize_loader_config(root.path()).unwrap();
    assert_eq!(on_disk(root.path()), written);
}

#[test]
fn unknown_keys_at_any_depth_are_ignored_and_kept_by_a_write() {
    let root = game();
    let mut newer = current();
    newer["futureSection"] = json!({"a": 1});
    newer["general"]["futureA"] = json!([1, 2]);
    newer["modules"]["wiki"]["futureB"] = json!(true);
    newer["modules"]["updates"]["automatic"]["futureC"] = json!({"deep": "er"});
    newer["general"]["uiTargets"]["visibility"]["client"]["pages"]["future-page"] = json!(false);
    newer["hotkeys"]["confirm"][0]["futureD"] = json!("x");
    newer["control"]["actions"]["futureAction"] = json!(false);
    put(root.path(), &newer);
    assert_eq!(
        ignored_keys(root.path()),
        [
            "control.actions.futureAction",
            "general.futureA",
            "general.uiTargets.visibility.client.pages.future-page",
            "hotkeys.confirm",
            "modules.updates.automatic.futureC",
            "modules.wiki.futureB",
        ],
        "root sections and free objects need no dropping"
    );

    update_loader(root.path(), |config| {
        assert!(config["general"].get("futureA").is_none());
        config["general"]["zoomPercent"] = json!(110);
        Ok(())
    })
    .unwrap();
    let mut wanted = newer.clone();
    wanted["general"]["zoomPercent"] = json!(110);
    assert_eq!(on_disk(root.path()), wanted);
}

#[test]
fn a_value_this_release_cannot_take_counts_as_not_set() {
    let root = game();
    let mut newer = current();
    newer["general"]["zoomPercent"] = json!("big");
    newer["logging"]["minimumLevel"] = json!("LOUD");
    newer["modules"]["wiki"]["itemsPerPage"] = json!(25);
    newer["modules"]["debugConsole"]["toggleKey"] = json!("not a key");
    newer["hotkeys"]["confirm"][0]["scancode"] = json!(5000);
    put(root.path(), &newer);

    let read = read_loader(root.path()).unwrap();
    assert_eq!(read["general"]["zoomPercent"], 100);
    assert_eq!(read["logging"]["minimumLevel"], "INFO");
    assert_eq!(read["modules"]["wiki"]["itemsPerPage"], 30);
    assert_eq!(read["modules"]["debugConsole"]["toggleKey"], "SDL:67");
    assert_eq!(read["hotkeys"]["confirm"].as_array().unwrap().len(), 1, "that key only");

    // a write keeps them
    update_loader(root.path(), |config| {
        config["general"]["compactMode"] = json!(true);
        Ok(())
    })
    .unwrap();
    let written = on_disk(root.path());
    assert_eq!(written["general"]["zoomPercent"], "big");
    assert_eq!(written["logging"]["minimumLevel"], "LOUD");
    assert_eq!(written["modules"]["wiki"]["itemsPerPage"], 25);
    assert_eq!(written["modules"]["debugConsole"]["toggleKey"], "not a key");
    assert_eq!(written["hotkeys"]["confirm"][0]["scancode"], 5000);
    assert_eq!(written["general"]["compactMode"], true);

    // until this release sets one of them itself
    update_loader(root.path(), |config| {
        config["general"]["zoomPercent"] = json!(120);
        Ok(())
    })
    .unwrap();
    assert_eq!(on_disk(root.path())["general"]["zoomPercent"], 120);
    assert_eq!(on_disk(root.path())["logging"]["minimumLevel"], "LOUD");
}

/// Review: a list this release changed kept what it ignored in it only while the number of elements was the same.
#[test]
fn a_list_this_release_changes_keeps_the_elements_and_keys_it_ignores() {
    let root = game();
    let key = |code: u64| json!({"scancode": code, "label": "K", "emoji": "!", "text": "x"});
    let mut newer = current();
    let (mut future, unusable) = (key(60), key(5000));
    future["futureD"] = json!("x");
    newer["hotkeys"]["confirm"] = json!([unusable, future, key(61), "F9", key(61)]);
    put(root.path(), &newer);
    assert_eq!(read_loader(root.path()).unwrap()["hotkeys"]["confirm"], json!([key(60), key(61)]));

    update_loader(root.path(), |config| {
        let keys = config["hotkeys"]["confirm"].as_array_mut().unwrap();
        keys.remove(1); // one goes, one comes
        keys.push(key(62));
        Ok(())
    })
    .unwrap();
    let written = on_disk(root.path())["hotkeys"]["confirm"].as_array().unwrap().clone();
    assert_eq!(written[..2], [future.clone(), key(62)]);
    assert!(written.contains(&unusable) && written.contains(&json!("F9")), "{written:?}");
    let read = read_loader(root.path()).unwrap();
    let codes: Vec<_> = read["hotkeys"]["confirm"].as_array().unwrap().iter().map(|key| &key["scancode"]).collect();
    assert_eq!(codes[..2], [60, 62], "what it wrote is what it reads");
}

/// A choice between nothing and an object (`oneOf`): the object is trimmed, not dropped.
#[test]
fn an_unknown_key_in_an_optional_object_takes_only_itself_out() {
    let root = game();
    let mut newer = current();
    newer["catalog"]["provider"]["baseUrl"] = json!("https://mirror.example");
    newer["catalog"]["provider"]["futureE"] = json!(true);
    put(root.path(), &newer);
    let read = read_loader(root.path()).unwrap();
    assert_eq!(read["catalog"]["provider"]["baseUrl"], "https://mirror.example");
    assert_eq!(ignored_keys(root.path()), ["catalog.provider.futureE"]);
    // a key that holds the characters of a JSON pointer
    newer["modules"]["modloaderUi"]["serverRights"]["groupLogSync"] = json!({"a/b~c": "yes", "Admins": true});
    put(root.path(), &newer);
    let read = read_loader(root.path()).unwrap();
    assert_eq!(read["modules"]["modloaderUi"]["serverRights"]["groupLogSync"], json!({"Admins": true}));
}

#[test]
fn no_shape_of_a_known_key_stops_a_read_or_a_start() {
    for (pointer, value) in [
        ("/schemaVersion", json!("2")),
        ("/schemaVersion", json!(2)),
        ("/logging", json!("loud")),
        ("/logging/minimumLevel", json!(null)),
        ("/modules", json!([])),
        ("/modules/debugConsole", json!(5)),
        ("/modules/sentry", json!({"enabled": true})),
        ("/modules/dllManager/profiles", json!([{"id": 1}])),
        ("/modules/dllManager/excludedDllNames", json!("a.dll")),
        ("/modules/worldEditor/toggleKey", json!({"key": "F9"})),
        ("/modules/debugConsole/window/position", json!({"x": 1})),
        ("/modules/wiki/refreshIntervalMinutes", json!(100000)),
        ("/modules/updates/system/latestRelease", json!({"unexpected": true})),
        ("/general", json!("x")),
        ("/general/uiTargets", json!({"wikiLinkTarget": "new-window"})),
        ("/paths", json!(null)),
        ("/paths/mods", json!(7)),
        ("/hotkeys/confirm", json!("F1")),
        ("/hotkeys/protectedKeys", json!(7)),
        ("/catalog/provider", json!({"kind": 1})),
        ("/control", json!({})),
        ("/runtime/profileId", json!("")),
        ("/modloader", json!("another")),
    ] {
        let root = game();
        let mut newer = current();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        newer.pointer_mut(parent).unwrap()[key] = value.clone();
        put(root.path(), &newer);

        let read = read_loader(root.path()).unwrap_or_else(|error| panic!("{pointer} {value}: {error}"));
        validate_document(root.path(), LOADER, &read)
            .unwrap_or_else(|error| panic!("{pointer} {value}: {error}"));
        initialize_loader_config(root.path()).unwrap_or_else(|error| panic!("{pointer} {value}: {error}"));
    }
}

#[test]
fn a_file_that_is_no_json_object_counts_as_absent_and_is_kept() {
    for bytes in [&b"{ \"general\": "[..], b"", b"[1, 2]", b"null"] {
        let root = game();
        fs::write(file(root.path()), bytes).unwrap();
        assert_eq!(read_loader(root.path()).unwrap(), read_loader_defaults().unwrap(), "{bytes:?}");
        assert_eq!(fs::read(file(root.path())).unwrap(), bytes, "a read changes nothing");
        initialize_loader_config(root.path()).unwrap();
        assert!(on_disk(root.path()).is_object());
        let kept = file(root.path()).with_file_name("modloader-config.json.broken");
        assert_eq!(fs::read(kept).unwrap(), bytes);
    }
}

#[test]
fn a_second_broken_file_does_not_replace_the_first_copy() {
    let root = game();
    let kept = file(root.path()).with_file_name("modloader-config.json.broken");
    fs::write(&kept, b"earlier").unwrap();
    fs::write(file(root.path()), b"later").unwrap();
    initialize_loader_config(root.path()).unwrap();
    assert_eq!(fs::read(&kept).unwrap(), b"earlier");
    let copies = fs::read_dir(kept.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().contains(".broken-"))
        .collect::<Vec<_>>();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(fs::read(&copies[0]).unwrap(), b"later");
}

/// Review: the copy could not be made when something else had its name, and then no start got past the settings.
#[test]
fn a_folder_in_the_place_of_the_copy_does_not_stop_it() {
    let root = game();
    let kept = file(root.path()).with_file_name("modloader-config.json.broken");
    fs::create_dir(&kept).unwrap();
    fs::write(file(root.path()), b"{").unwrap();
    let copy = keep_broken(&file(root.path())).unwrap().unwrap();
    assert_ne!(copy, kept);
    assert_eq!(fs::read(copy).unwrap(), b"{");
    initialize_loader_config(root.path()).unwrap();
}

#[test]
fn a_byte_order_mark_is_no_damage() {
    let root = game();
    let mut bytes = b"\xEF\xBB\xBF".to_vec();
    bytes.extend(br#"{"general":{"zoomPercent":80}}"#);
    fs::write(file(root.path()), bytes).unwrap();
    assert_eq!(read_loader(root.path()).unwrap()["general"]["zoomPercent"], 80);
    initialize_loader_config(root.path()).unwrap();
    assert!(!file(root.path()).with_file_name("modloader-config.json.broken").exists());
}

#[test]
fn a_start_says_what_is_ignored_once_per_release_and_set_of_keys() {
    let root = game();
    assert_eq!(startup_notice(root.path(), "1.8.5").unwrap(), None, "no file yet");
    let mut newer = current();
    newer["general"]["discordRichPresence"] = json!(false);
    put(root.path(), &newer);
    let said = Notice::Ignored { keys: vec!["general.discordRichPresence".into()] };
    assert_eq!(startup_notice(root.path(), "1.8.5").unwrap(), Some(said.clone()));
    assert_eq!(startup_notice(root.path(), "1.8.5").unwrap(), None);
    // the start's own write changes nothing about it
    initialize_loader_config(root.path()).unwrap();
    assert_eq!(startup_notice(root.path(), "1.8.5").unwrap(), None);
    assert_eq!(startup_notice(root.path(), "1.8.6").unwrap(), Some(said.clone()), "another release");
    newer["general"]["another"] = json!(1);
    put(root.path(), &newer);
    let Some(Notice::Ignored { keys }) = startup_notice(root.path(), "1.8.6").unwrap() else {
        panic!("another set of keys");
    };
    assert_eq!(keys, ["general.another", "general.discordRichPresence"], "sorted");

    // a clean file forgets, so that it is said again should the keys come back
    put(root.path(), &current());
    assert_eq!(startup_notice(root.path(), "1.8.6").unwrap(), None);
    assert!(!file(root.path()).with_file_name(SAID_FILE).exists());

    fs::write(file(root.path()), b"{").unwrap();
    let Some(Notice::Broken { kept }) = startup_notice(root.path(), "1.8.6").unwrap() else {
        panic!("broken");
    };
    assert_eq!(fs::read(kept).unwrap(), b"{");
}

#[test]
fn a_newer_client_setups_mods_folder_stays_as_that_release_wrote_it() {
    let root = game();
    let mut newer: Value = serde_json::from_str(NEWER).unwrap();
    newer["clientProfiles"]["active"] = json!("friends");
    newer["paths"]["mods"] = json!("shroudforge/client-profiles/friends/mods");
    put(root.path(), &newer);
    initialize_loader_config(root.path()).unwrap();
    assert_eq!(on_disk(root.path())["paths"]["mods"], "shroudforge/client-profiles/friends/mods");
    assert!(
        crate::paths::mods_dir(&root.path().canonicalize().unwrap()).ends_with("client-profiles/friends/mods"),
        "this release reads that folder"
    );
    // a folder this release was given since is kept as it is
    update_loader(root.path(), |config| {
        config["paths"]["mods"] = json!("mods");
        Ok(())
    })
    .unwrap();
    assert_eq!(on_disk(root.path())["paths"]["mods"], "mods");
}

#[test]
fn a_server_settings_file_is_read_and_written_the_same_way() {
    let root = game();
    let path = root.path().join("server-modloader-config.json");
    let mut newer = current();
    newer["general"]["discordRichPresence"] = json!(true);
    fs::write(&path, serde_json::to_vec(&newer).unwrap()).unwrap();
    let read = read_loader_file(root.path(), &path).unwrap();
    assert!(read["general"].get("discordRichPresence").is_none());
    crate::config::update_loader_file(root.path(), &path, |config| {
        config["general"]["zoomPercent"] = json!(75);
        Ok(())
    })
    .unwrap();
    let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(written["general"]["discordRichPresence"], true);
    assert_eq!(written["general"]["zoomPercent"], 75);
    // an older server's settings, without what came since, and with a byte order mark
    fs::write(&path, b"\xEF\xBB\xBF{\"general\":{\"zoomPercent\":80}}").unwrap();
    let read = read_loader_file(root.path(), &path).unwrap();
    assert_eq!(read["general"]["zoomPercent"], 80);
    assert_eq!(read["modules"], current()["modules"]);
    fs::write(&path, b"{").unwrap();
    assert!(read_loader_file(root.path(), &path).is_err(), "a file picked by hand that is no JSON stays an error");
}

#[test]
fn the_migrations_write_a_file_with_newer_keys_and_keep_them() {
    let root = game();
    let mut newer = current();
    newer["general"]["discordRichPresence"] = json!(true);
    newer["modules"]["worldEditor"]["toggleKey"] = json!(4);
    newer["modules"]["wiki"]["refreshIntervalMinutes"] = json!(5);
    put(root.path(), &newer);
    assert!(crate::config::migrate_legacy_toggle_key_settings(root.path()).unwrap());
    let written = on_disk(root.path());
    assert_eq!(written["modules"]["worldEditor"]["toggleKey"], "Mouse:2");
    assert_eq!(written["general"]["discordRichPresence"], true);
    let _ = crate::config::migrate_wiki_refresh_interval(root.path()).unwrap();
    let written = on_disk(root.path());
    assert_eq!(written["modules"]["wiki"]["refreshIntervalMinutes"], 1440);
    assert_eq!(written["general"]["discordRichPresence"], true);
}
