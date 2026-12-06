// SPDX-License-Identifier: MIT
//! Kiln layer: `shroudforge_restore_clean` (kiln/abi/restore_clean.h, kiln_restore_clean.rs), Kiln's "Play once: Without
//! mods", through the export, on a small, valid game archive after a real startup pass. The clean copy goes back only
//! over the output ShroudForge's last pass left, as its record proves it; anything else stays as it is, and nothing but
//! the clean copy is written: no settings, no updater, no record of the pass.

use super::kiln_retry_tests::Game;
use super::*;
use kfc::{
    container::{KFCFile, KFCWriteOptions, KFCWriter},
    guid::ContentHash,
    reflection::TypeRegistry,
};
use std::{fs, rc::Rc};

const RESTORED: i32 = 1;
const NOTHING: i32 = 0;
const UNTOUCHED: i32 = -1;

/// The export's answer and its reason.
fn restore(game: &Game) -> (i32, String) {
    let wide: Vec<u16> = game.0.to_str().unwrap().encode_utf16().chain(Some(0)).collect();
    let mut reason = [0u8; 2048];
    let code = unsafe { crate::shroudforge_restore_clean(wide.as_ptr(), reason.as_mut_ptr().cast(), reason.len()) };
    let end = reason.iter().position(|byte| *byte == 0).unwrap();
    (code, String::from_utf8(reason[..end].to_vec()).unwrap())
}

fn pair(game: &Game) -> (Vec<u8>, Vec<u8>) {
    let read = |name: &str| fs::read(game.0.join(name)).unwrap();
    (read("enshrouded.kfc"), read("enshrouded.kfc_resources"))
}

/// What a restore-only start must leave as it is besides the game data: the player's settings, ShroudForge's record of
/// its last pass, the package's switch, the backups.
fn kept(game: &Game) -> Vec<Vec<u8>> {
    let state = shroudforge_loader_config::paths::state_file(&game.0);
    [
        shroudforge_loader_config::paths::loader_config(&game.0),
        state,
        shroudforge_loader_config::paths::mods_dir(&game.0).join("alpha/extended.mod.json"),
        game.0.join("enshrouded.kfc.bak"),
        game.0.join("enshrouded.kfc_resources.bak"),
    ]
    .iter()
    .map(|path| fs::read(path).unwrap_or_default())
    .collect()
}

/// A game whose startup pass applied the package `alpha`: (the game, its clean pair).
fn modded(name: &str) -> (Game, (Vec<u8>, Vec<u8>)) {
    let game = Game::new(name);
    let vanilla = pair(&game);
    game.package("alpha", "return {}", &[]);
    run_startup(&game.0).unwrap();
    assert!(pair(&game) != vanilla, "the pass changed the game data");
    assert!(shroudforge_game_assets::prepared_stamp::left_live_header(&game.0, "enshrouded"));
    (game, vanilla)
}

fn set_status(game: &Game, record: serde_json::Value) {
    shroudforge_loader_config::config::write_document(&game.0, shroudforge_game_assets::documents::APPLIED, &record)
        .unwrap();
}

/// A case that must change nothing at all: the answer, its reason, and every file as it was.
fn untouched(game: &Game, words: &str) {
    let (before, files) = (pair(game), kept(game));
    let (code, reason) = restore(game);
    assert_eq!(code, UNTOUCHED, "{reason}");
    assert!(reason.contains(words), "{reason}");
    assert!(pair(game) == before, "the game data stays as it is: {reason}");
    assert!(kept(game) == files, "and nothing else is written: {reason}");
}

#[test]
fn its_own_last_output_goes_back_to_the_clean_copy_and_the_next_start_applies_again() {
    let (game, vanilla) = modded("restore-clean");
    let (modded_pair, files) = (pair(&game), kept(&game));
    let (code, reason) = restore(&game);
    assert_eq!(code, RESTORED, "{reason}");
    assert!(pair(&game) == vanilla, "the clean pair is back, byte for byte");
    assert!(kept(&game) == files, "the settings, the record of the pass, the switch and the backups stay as they were");
    assert!(
        !shroudforge_game_assets::prepared_stamp::record_path(&game.0, "enshrouded").exists(),
        "the proof of the output that is no longer there is gone"
    );
    assert!(game.log().contains("restore-clean"), "{}", game.log());
    // the next start with the package on applies it again
    run_startup(&game.0).unwrap();
    assert_eq!(game.record()["mods"][0]["id"], "alpha", "{}", game.record());
    assert!(pair(&game) == modded_pair, "the modded data is back");
}

#[test]
fn nothing_on_record_or_the_clean_copy_already_there_is_nothing_to_do() {
    let game = Game::new("restore-clean-nothing");
    let (code, reason) = restore(&game);
    assert_eq!((code, reason.as_str()), (NOTHING, "no startup pass of ShroudForge is on record"));
    let (game, vanilla) = modded("restore-clean-twice");
    assert_eq!(restore(&game).0, RESTORED);
    let files = kept(&game);
    let (code, reason) = restore(&game);
    assert_eq!(code, NOTHING, "{reason}");
    assert!(reason.contains("already ShroudForge's clean copy"), "{reason}");
    assert!(pair(&game) == vanilla && kept(&game) == files);
}

/// Review (K2, 2026-12-06): with every package off, ShroudForge's normal pass replaced another writer's header and
/// resources with the backup pair: its baseline check proves only that the game files were built from the backup.
#[test]
fn another_writers_output_is_left_as_it_is() {
    let (game, _) = modded("restore-clean-foreign");
    let base = Rc::new(KFCFile::from_path(game.0.join("enshrouded.kfc"), false).unwrap());
    let options = KFCWriteOptions { overwrite_containers: true, truncate_containers: true, ..Default::default() };
    let mut writer = KFCWriter::new_incremental_with_options(&game.0, "enshrouded", base, Rc::new(TypeRegistry::default()),
        options).unwrap();
    writer.write_content(&ContentHash::from_data(b"another writer's content"), b"another writer's content").unwrap();
    writer.finalize().unwrap();
    assert!(!shroudforge_game_assets::prepared_stamp::left_live_header(&game.0, "enshrouded"));
    untouched(&game, "is not the one ShroudForge's last startup pass left");
}

/// A same-size edit outside the resource hash's ends is still another writer's output when its mtime changes,
/// including a subsecond change (the proof must not round to seconds on Windows or Linux).
#[test]
fn a_middle_resource_edit_with_a_changed_mtime_is_left_as_it_is() {
    use std::time::{Duration, UNIX_EPOCH};
    const EDGE: usize = 1 << 20;
    let game = Game::new("restore-clean-resource-middle");
    let path = game.0.join("enshrouded.kfc_resources");
    // Pad the clean pair before the real pass, so its recorded output takes the sampled-hash path.
    fs::File::options().write(true).open(&path).unwrap().set_len((4 * EDGE) as u64).unwrap();
    game.package("alpha", "return {}", &[]);
    run_startup(&game.0).unwrap();
    assert!(shroudforge_game_assets::prepared_stamp::proves_live_output(&game.0, "enshrouded").is_ok());
    let before = fs::read(&path).unwrap();
    assert!(before.len() > 3 * EDGE);
    let time = fs::metadata(&path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
    // A different fraction of the same second: a seconds-only comparison would miss the edit.
    let millis = if time.subsec_nanos() < 500_000_000 { 750 } else { 250 };
    let changed = UNIX_EPOCH + Duration::from_secs(time.as_secs()) + Duration::from_millis(millis);
    let mut foreign = before.clone();
    foreign[2 * EDGE] ^= 1;
    fs::write(&path, &foreign).unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(changed).unwrap();
    let actual = fs::metadata(&path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
    assert_eq!(actual.as_secs(), time.as_secs());
    assert_ne!(actual, time, "the file system must retain the subsecond mtime change");
    let after = fs::read(&path).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(&after[..EDGE], &before[..EDGE]);
    assert_eq!(&after[after.len() - EDGE..], &before[before.len() - EDGE..]);
    assert_ne!(after[2 * EDGE], before[2 * EDGE]);
    untouched(&game, "enshrouded.kfc_resources changed since ShroudForge's last startup pass");
}

#[test]
fn a_pass_that_did_not_finish_or_failed_is_left_as_it_is() {
    let (game, _) = modded("restore-clean-preparing");
    set_status(&game, serde_json::json!({"schemaVersion": 1, "status": "preparing", "target": "enshrouded"}));
    untouched(&game, "did not finish");
    let (game, _) = modded("restore-clean-failed");
    set_status(&game, serde_json::json!({"schemaVersion": 1, "status": "failed", "phase": "startup",
        "target": "enshrouded", "completedAt": 1, "error": "a package failed"}));
    untouched(&game, "failed");
}

/// An interrupted change of the game files (ShroudForge's transaction folder) is not finished or undone here: that is the
/// normal pass's recovery, which this mode never runs.
#[test]
fn an_interrupted_change_is_left_as_it_is() {
    let (game, _) = modded("restore-clean-interrupted");
    let stage = shroudforge_game_assets::transaction::begin(&game.0, "enshrouded").unwrap();
    fs::write(stage.join("enshrouded.kfc"), b"half of a change").unwrap();
    untouched(&game, "interrupted");
    assert!(stage.join("enshrouded.kfc").is_file(), "the transaction is left for the next start's recovery");
}

/// A clean copy that is not the one the last pass built over (set aside and replaced, another game build's) never goes
/// back.
#[test]
fn a_clean_copy_the_last_pass_did_not_build_over_is_not_used() {
    let (game, _) = modded("restore-clean-other-copy");
    let other = game.0.join("other-build");
    fs::create_dir_all(&other).unwrap();
    for extension in ["kfc", "kfc_resources"] {
        fs::write(other.join(format!("enshrouded.{extension}")), []).unwrap();
    }
    KFCWriter::<Rc<KFCFile>, _>::new(&other, "enshrouded", Rc::new(TypeRegistry::default()), "another build")
        .unwrap()
        .finalize()
        .unwrap();
    for extension in ["kfc", "kfc_resources"] {
        fs::copy(other.join(format!("enshrouded.{extension}")), game.0.join(format!("enshrouded.{extension}.bak"))).unwrap();
    }
    untouched(&game, "clean copy");
}

/// Review (K2): the prepare export started ShroudForge's config controller (a process; the Windows updater too).
#[cfg(target_os = "linux")]
#[test]
fn no_updater_or_controller_is_started() {
    use std::os::unix::fs::PermissionsExt;
    let (game, _) = modded("restore-clean-updater");
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["modules"]["updates"]["enabled"] = true.into();
    fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let executable = shroudforge_loader_config::paths::updater_executable(&game.0);
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    // an inert local double that only leaves a mark
    fs::write(&executable, "#!/bin/sh\nprintf invoked > \"$3/restore-clean-updater-started\"\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let (code, reason) = restore(&game);
    assert_eq!(code, RESTORED, "{reason}");
    let marker = game.0.join("restore-clean-updater-started");
    for _ in 0..100 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!marker.exists(), "restore-only started the updater controller");
}

/// Review (K2): the prepare export ran the post-install migrations, which rewrote the player's settings.
#[test]
fn the_players_settings_are_not_rewritten() {
    let (game, _) = modded("restore-clean-settings");
    let path = shroudforge_loader_config::paths::loader_config(&game.0);
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["modules"]["worldEditor"]["toggleKey"] = serde_json::json!(4);
    fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let before = fs::read(&path).unwrap();
    let (code, reason) = restore(&game);
    assert_eq!(code, RESTORED, "{reason}");
    assert!(fs::read(&path).unwrap() == before, "restore-only rewrote the player's settings");
}
