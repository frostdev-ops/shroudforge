// SPDX-License-Identifier: MIT
//! Kiln layer: a start in a game folder where a newer ShroudForge left its settings file (loader-config's
//! kiln_lenient_settings.rs). A player who tried 1.9.0 and came back had no ShroudForge mod at all.

use super::kiln_retry_tests::Game;
use super::*;
use serde_json::{Value, json};
use std::fs;

fn settings(game: &Game) -> Value {
    serde_json::from_slice(&fs::read(shroudforge_loader_config::paths::loader_config(&game.0)).unwrap()).unwrap()
}

#[test]
fn a_start_with_the_settings_of_a_newer_shroudforge_applies_the_mods_and_keeps_them() {
    let game = Game::new("newer-settings");
    game.package("alpha", "return {}", &[]);
    // what the player's file had, and more of what 1.9.0 writes
    let mut config = settings(&game);
    config["general"]["discordRichPresence"] = json!(true);
    config["modules"]["sentry"]["consentVersion"] = json!(2);
    config["modules"]["updates"]["automatic"]["serverWindow"] = json!("03:00-05:00");
    config["clientProfiles"] = json!({"active": "default", "revision": 0, "entries": [{"id": "default", "name": "Default"}]});
    fs::write(shroudforge_loader_config::paths::loader_config(&game.0), serde_json::to_vec_pretty(&config).unwrap())
        .unwrap();

    crate::report_settings(&game.0);
    run_startup(&game.0).unwrap();
    assert_eq!(game.record()["status"], "applied", "{}", game.record());
    let written = settings(&game);
    assert_eq!(written["general"]["discordRichPresence"], true);
    assert_eq!(written["modules"]["sentry"]["consentVersion"], 2);
    assert_eq!(written["modules"]["updates"]["automatic"]["serverWindow"], "03:00-05:00");
    assert_eq!(written["clientProfiles"], config["clientProfiles"]);
    let said = |log: &str| log.lines().filter(|line| line.contains("does not use these settings")).count();
    let log = game.log();
    assert_eq!(said(&log), 1, "{log}");
    assert!(log.contains("ShroudForge 1.") && log.contains("general.discordRichPresence"), "{log}");
    assert!(log.contains("modules.sentry.consentVersion"), "{log}");
    // the next start with the same file does not say it again
    crate::report_settings(&game.0);
    run_startup(&game.0).unwrap();
    assert_eq!(said(&game.log()), 1, "{}", game.log());
}

#[test]
fn a_start_with_a_settings_file_that_is_no_json_applies_the_mods_and_keeps_the_file() {
    let game = Game::new("broken-settings");
    game.package("alpha", "return {}", &[]);
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    fs::write(&path, b"{ \"general\": ").unwrap();

    crate::report_settings(&game.0);
    run_startup(&game.0).unwrap();
    assert_eq!(game.record()["status"], "applied", "{}", game.record());
    assert!(settings(&game).is_object(), "a whole file again");
    assert_eq!(fs::read(path.with_file_name("modloader-config.json.broken")).unwrap(), b"{ \"general\": ");
    assert!(game.log().contains("is not a JSON object"), "{}", game.log());
}

/// Review: Kiln's helper runs the pass before the game starts. It said the line in ShroudForge's log, where Kiln's log
/// does not look yet, and the game's start then said nothing.
#[test]
fn the_pass_before_the_start_leaves_the_settings_and_what_is_said_of_them_to_the_start() {
    let game = Game::new("ahead-settings");
    game.package("alpha", "return {}", &[]);
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    let mut newer = settings(&game);
    newer["general"]["discordRichPresence"] = json!(true);
    for (file, line) in [
        (serde_json::to_vec(&newer).unwrap(), "general.discordRichPresence"),
        (b"{ \"general\": ".to_vec(), "is not a JSON object"),
    ] {
        fs::write(&path, &file).unwrap();
        let outcome = run_ahead(&game.0, "enshrouded", None, None);
        assert!(matches!(outcome, AheadOutcome::Applied | AheadOutcome::AlreadyApplied), "{outcome:?}");
        assert_eq!(fs::read(&path).unwrap(), file, "the helper only reads the settings");
        assert!(!game.log().contains(line), "{}", game.log());
        crate::report_settings(&game.0);
        run_startup(&game.0).unwrap();
        assert!(game.log().contains(line), "{}", game.log());
    }
    // the first start ever: no settings file, and the start finds the helper's pass
    fs::remove_file(&path).unwrap();
    let outcome = run_ahead(&game.0, "enshrouded", None, None);
    assert_eq!(outcome, AheadOutcome::AlreadyApplied);
    assert!(!path.exists());
    run_startup(&game.0).unwrap();
    assert!(path.is_file());
}

/// Review: a settings file that cannot be written failed the whole pass. The start only reads it then.
#[cfg(windows)]
#[test]
fn a_read_only_settings_file_stops_no_mod() {
    let game = Game::new("read-only-settings");
    game.package("alpha", "return {}", &[]);
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    let before = fs::read(&path).unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    let started = run_startup(&game.0);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
    started.unwrap();
    assert_eq!(game.record()["status"], "applied", "{}", game.record());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(game.log().contains("could not be written"), "{}", game.log());
}

/// Found on Windows on 2026-12-23: Windows PowerShell's `-Encoding UTF8` puts a byte order mark in front of a file, and
/// a start with such files loaded no mod.
#[test]
fn byte_order_marks_in_the_settings_and_a_mods_files_stop_nothing() {
    let game = Game::new("byte-order-marks");
    game.package("alpha", "require('part')\nreturn {}", &[]);
    let mods = shroudforge_loader_config::paths::mods_dir(&game.0);
    fs::write(mods.join("alpha/src/part.lua"), "return {}").unwrap();
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    let mut config = settings(&game);
    config["general"]["zoomPercent"] = json!(90);
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let files = ["mod.json", "extended.mod.json", "src/mod.lua", "src/part.lua"].map(|name| mods.join("alpha").join(name));
    for file in files.iter().chain([&path]) {
        let marked = [&b"\xEF\xBB\xBF"[..], &fs::read(file).unwrap()].concat();
        fs::write(file, marked).unwrap();
    }
    run_startup(&game.0).unwrap();
    let record = game.record();
    assert_eq!(record["status"], "applied", "{record} {}", game.log());
    assert_eq!(record.get("skipped"), None, "the mod's Lua files load: {record}");
    let manifest = shroudforge_package::read_manifest_path(&game.0, &mods.join("alpha")).unwrap();
    assert!(manifest.enabled, "its switch in extended.mod.json is read");
    assert_eq!(settings(&game)["general"]["zoomPercent"], 90, "the settings keep their values");
}
