// SPDX-License-Identifier: MIT
//! Kiln layer (0.2.0-dev.32.25): `shroudforge_restore_clean` (kiln/abi/restore_clean.h), for Kiln's "Play once: Without
//! mods". A player's start without mods ran on the game data that his last modded start's pass had written, and the game
//! crashed. This puts ShroudForge's clean copy of the game data back, but only over the output its last startup pass left,
//! as that pass's record proves it (`prepared_stamp::proves_live_output`), and does nothing else: no settings,
//! migrations, updater or controller, no package scan, no record of a pass, and none of the normal pass's recovery (an
//! interrupted change stays for the next start's). Anything it cannot prove stays as it is, with the reason. Kiln's
//! review (2026-12-06) of the first way, the normal pass with every package off: it replaced another writer's output
//! (the pass's baseline check proves only that the game files were built from the backup), rewrote the player's
//! settings and started the config controller.

use std::{fs, io::Read, path::Path};

pub(crate) enum Restore {
    /// Its last pass's output was proven, and the clean copy is back.
    Restored,
    /// Nothing of ShroudForge's to put back (why).
    Nothing(String),
    /// Not proven (why): nothing was written.
    Untouched(String),
    /// Proven, but the restore did not complete (why): the previous pair stays, or the next start's recovery finishes it.
    Failed(String),
}

pub(crate) fn restore_clean(game: &Path) -> Restore {
    let outcome = decide(game);
    let line = match &outcome {
        Restore::Restored => "the output of ShroudForge's last startup pass went back to its clean copy of the game data \
            (Kiln's play once without mods); no mod runs this start"
            .to_owned(),
        Restore::Nothing(why) => format!("nothing to put back (Kiln's play once without mods): {why}"),
        Restore::Untouched(why) => format!("the game data is left as it is (Kiln's play once without mods): {why}"),
        Restore::Failed(why) => format!("the clean copy did not go back (Kiln's play once without mods): {why}"),
    };
    let _ = shroudforge_logging::append(game, 'I', "restore-clean", &line);
    outcome
}

fn decide(game: &Path) -> Restore {
    use Restore::{Nothing, Untouched};
    let stem = match super::process_target_name(game) {
        Ok(stem) => stem,
        Err(error) => return Untouched(error.to_string()),
    };
    // ShroudForge's own lock of the game data for a pass, held to the end
    let _lease = match super::startup_asset_lease(&shroudforge_loader_config::paths::startup_asset_lock(game)) {
        Ok(lease) => lease,
        Err(error) => return Untouched(format!("another ShroudForge start holds the game data ({error})")),
    };
    // ShroudForge's record of its last pass (state.json "assets"), only read: no defaults or schema migration written
    let state = shroudforge_loader_config::paths::state_file(game);
    let read = match fs::read(&state) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Value::Null),
        Err(error) => Err(error.to_string()),
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| error.to_string()),
    };
    let assets = match read {
        Ok(mut value) => value.get_mut("assets").map(serde_json::Value::take).unwrap_or_default(),
        Err(error) => {
            return Untouched(format!("ShroudForge's record of its last startup pass ({}) cannot be read: {error}",
                state.display()));
        }
    };
    let status = assets["status"].as_str().unwrap_or_default();
    if !matches!(status, "applied" | "preparing" | "failed") {
        return Nothing("no startup pass of ShroudForge is on record".into());
    }
    let stage = shroudforge_game_assets::transaction::directory(game, stem);
    if fs::symlink_metadata(&stage).is_ok() {
        return Untouched(format!("an interrupted change of the game data is on record ({}); ShroudForge's next start \
            finishes or undoes it", stage.display()));
    }
    match same_pair(game, stem) {
        Ok(true) => {
            return Nothing(format!("the game data is already ShroudForge's clean copy ({stem}.kfc.bak, \
                {stem}.kfc_resources.bak)"));
        }
        Ok(false) => {}
        Err(error) => return Untouched(error),
    }
    match status {
        "preparing" => return Untouched("ShroudForge's last startup pass did not finish (its record says preparing)".into()),
        "failed" => return Untouched("ShroudForge's last startup pass failed, so what it left is not proven".into()),
        _ if assets["target"] != stem => {
            return Untouched(format!("ShroudForge's record of its last startup pass is of {}, not {stem}", assets["target"]));
        }
        _ => {}
    }
    if let Err(why) = shroudforge_game_assets::prepared_stamp::proves_live_output(game, stem) {
        return Untouched(why);
    }
    // the pass's own check of its clean copy, never a new one taken from the game's files
    match shroudforge_api::check_working_baseline(game, stem, true) {
        shroudforge_api::Baseline::Restore { doubt: None, .. } => {}
        shroudforge_api::Baseline::Restore { doubt: Some(doubt), .. } => {
            return Untouched(format!("Steam's manifest does not list its clean copy ({stem}.kfc.bak, \
                {stem}.kfc_resources.bak) as the installed build's own ({doubt})"));
        }
        shroudforge_api::Baseline::Missing => return Untouched(format!("{stem}.kfc.bak, its clean copy, is missing")),
        shroudforge_api::Baseline::Retake(why) | shroudforge_api::Baseline::Refuse(why) => {
            return Untouched(format!("its clean copy cannot be used: {why}"));
        }
    }
    restore(game, stem)
}

/// Proven: the record of the output that goes away goes first, as in the pass, then the pair in one transaction.
fn restore(game: &Path, stem: &str) -> Restore {
    let forgotten = shroudforge_game_assets::prepared_stamp::forget(game, stem)
        .and_then(|()| shroudforge_api::change_journal::forget(game, stem));
    if let Err(error) = forgotten {
        return Restore::Failed(format!("the record of its last pass cannot be removed ({error}); the game data is as it was"));
    }
    match game.to_str() {
        Some(root) if shroudforge_api::restore_checked(root, stem) => Restore::Restored,
        _ => Restore::Failed("the clean copy could not be put back (ShroudForge's log says why); the game data is as it \
            was, or ShroudForge's next start finishes the change"
            .into()),
    }
}

/// Are the game's pair and the clean copy the same bytes? Sizes first: a pass only appends to the resource file.
fn same_pair(game: &Path, stem: &str) -> Result<bool, String> {
    for extension in ["kfc", "kfc_resources"] {
        let live = game.join(format!("{stem}.{extension}"));
        let same = same_file(&live, &game.join(format!("{stem}.{extension}.bak")))
            .map_err(|error| format!("{} cannot be compared with its clean copy: {error}", live.display()))?;
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

fn same_file(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (Ok(one), Ok(two)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return Ok(false);
    };
    if !one.is_file() || !two.is_file() || one.len() != two.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (fs::File::open(a)?, fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    let mut left = one.len();
    while left > 0 {
        let n = x.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        a.read_exact(&mut x[..n])?;
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        left -= n as u64;
    }
    Ok(true)
}
