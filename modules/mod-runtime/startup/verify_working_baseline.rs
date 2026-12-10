// SPDX-License-Identifier: MIT
//! Kiln layer: whether the working baseline may go back over the game files before a startup asset pass.
//!
//! ShroudForge restores `<stem>.kfc.bak` and `<stem>.kfc_resources.bak` over the game files before every pass. It
//! checked only that the header backup has the game's version tag and archive format (`validate_backup`). A player's
//! header backup from before a game update that kept the version tag went back over the updated files, and the pass
//! failed with "failed to fill whole buffer": the old header pointed past the end of the resource file
//! (0.2.0-dev.30.6 report). Nothing checked that the companion belongs to the header either.
//!
//! Now the pair goes back only when
//! - it is whole: both backups are the pair `<stem>.kfc.baseline.json` recorded when it was made (size and SHA-256,
//!   `game-files/record_working_baseline.rs`), or, for a pair without a record, the header backup's resource data
//!   fits in the companion; and
//! - it is the source of the game's files: the live header is the header backup, or was built over it. Every archive
//!   writer this runtime and Kiln use (kfc's `KFCWriter::new_incremental`) keeps the baseline's containers, contents
//!   and resource chunks where they were and only appends, so a header built over the backup lists all of those
//!   unchanged. A game update or Steam's file check writes a header of its own.
//!
//! When the backups are not the source of the game's files, the game's files are a game archive of their own (an
//! update, Steam's file check): the old pair is set aside and a new one is made from them. Where Steam's manifest of
//! the installed build is there (`game-files/check_steam_installed_files.rs`), it decides too (0.2.0-dev.31.13): game
//! files it lists byte for byte are the ones Steam installed and are taken; game files it lists otherwise were changed
//! since by some program and are refused, with what the player does. The recovery after a failed pass asks the same
//! (`recover_failed_startup_assets.rs`). When the game's files were
//! built from a pair that is not whole, or are what this runtime's last pass wrote, neither the pair nor the game's
//! files are a clean copy: the start refuses and says to verify the game files.
//!
//! A whole pair that the game's files were built from is not yet the game's own (stale game data, 0.2.0-dev.31.next).
//! A loader's first copy of game files that another loader had already patched is such a pair: HadToRegister's
//! (2026-11-26) was made on 2026-11-13 from game files that carried Auto Loot Plus's auto-smash program, recorded on
//! 11-23 by the first start that kept records, and went back before every pass after the mod was removed, so props
//! broke on their own within 15 m for weeks, until Steam's file check. Before it goes back, Steam's manifest of the
//! installed build is asked about the pair itself (`steam_files::installed_backups`; the SHA-1s its record keeps stand
//! for its bytes once the record is checked). A pair Steam lists byte for byte goes back. A pair Steam lists otherwise
//! is not the installed build's own: when the game's files are Steam's, it is set aside and a new one is made from them.
//! Otherwise the start refuses, in plain words, with what the player does ([`STALE_WORDS`]), only where the pair is
//! proven to carry a mod's changes: it holds a program a known mod creates ([`KNOWN_LEFTOVERS`]), or its resource file
//! is the one Steam installed with more data after it (`steam_files::extends`: an archive writer only appends there).
//! Without such proof (review, 0.2.0-dev.31.next) the pair goes back as before and the start says why it is in doubt
//! ([`Baseline::Restore`]'s `doubt`): Steam's appmanifest can name a build whose files are not the ones in the folder
//! (an update it has not finished, a folder copied from another PC), and a refusal there would stop every ShroudForge
//! mod on a guess. Where no manifest is there (a SteamCMD server, a folder outside a Steam library) only a known mod's
//! program refuses. Nothing here writes.

use kfc::container::KFCFile;
use shroudforge_game_assets::baseline_record::{self, Recorded};
use std::{fs, path::Path, time::SystemTime};

/// What a start does with the working baseline before its pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Baseline {
    /// There is no header backup: the pass makes the pair from the game's files, as ShroudForge's first pass does.
    Missing,
    /// The pair goes back over the game's files. `recorded`: the record already describes it, with the SHA-1s Steam's
    /// manifests are compared with (otherwise the pair is recorded once it is restored). `doubt`: why Steam's manifest
    /// of the installed build does not vouch for the pair, when nothing in it shows a mod's changes either (the start
    /// says so and goes on as before this check).
    Restore { recorded: bool, doubt: Option<String> },
    /// The pair is not the source of the game's files, which are a game archive of their own: set the pair aside and
    /// make a new one from them (why, in words).
    Retake(String),
    /// Neither the pair nor the game's files are a clean copy (why, in words, with what the player does).
    Refuse(String),
}

/// What to do with the working baseline of `stem` in `game_dir`. `live_is_last_output`: the live header is the one
/// the last successful pass of this runtime left (`prepared_stamp::left_live_header`, read before the pass removes
/// that record), so it is never taken for a clean copy.
pub fn check_working_baseline(
    game_dir: impl AsRef<Path>,
    stem: &str,
    live_is_last_output: bool,
) -> Baseline {
    let game = game_dir.as_ref();
    let kfc = game.join(format!("{stem}.kfc"));
    let resources = game.join(format!("{stem}.kfc_resources"));
    let bak = game.join(format!("{stem}.kfc.bak"));
    let resources_bak = game.join(format!("{stem}.kfc_resources.bak"));
    let (bak_name, resources_bak_name) = (format!("{stem}.kfc.bak"), format!("{stem}.kfc_resources.bak"));
    match fs::symlink_metadata(&bak) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let live = KFCFile::from_path(&kfc, false).ok();
            return match live {
                Some(live) => match replacement(game, &resources, &live, stem, live_is_last_output, format!("{bak_name} is missing")) {
                    Baseline::Retake(_) => Baseline::Missing,
                    other => other,
                },
                None => Baseline::Refuse(refusal(stem, &format!("{bak_name} is missing"), "cannot be read")),
            };
        }
        Err(error) => return Baseline::Refuse(format!("{bak_name} cannot be read: {error}")),
        Ok(metadata) if !metadata.is_file() => {
            return Baseline::Refuse(format!("{bak_name} is not a file; move it out of the game folder"));
        }
        Ok(_) => {}
    }
    let live = KFCFile::from_path(&kfc, false).ok();
    let base = KFCFile::from_path(&bak, false).ok();

    // ShroudForge's own rule first: a backup of another game version or archive format is replaced.
    let incompatible = match (camino::Utf8Path::from_path(&kfc), camino::Utf8Path::from_path(&bak)) {
        (Some(kfc), Some(bak)) => !super::manage_asset_baseline::validate_backup(kfc, bak),
        _ => false,
    };
    if live.is_some() && incompatible {
        let why = match (&base, &live) {
            (None, _) => format!("{bak_name} is not a readable game archive"),
            (Some(base), Some(live)) if base.game_version() != live.game_version() => format!(
                "it is of game version {}, the game's files are of {}",
                base.game_version(),
                live.game_version()
            ),
            _ => "it is in another archive format than the game's files".into(),
        };
        return replacement(game, &resources, live.as_ref().unwrap(), stem, live_is_last_output, why);
    }
    let Some(base) = base else {
        return Baseline::Refuse(refusal(stem, &format!("{bak_name} is not a readable game archive"), "cannot be read"));
    };

    // Is the pair whole?
    let recorded = match baseline_record::check(game, stem) {
        Ok(recorded) => recorded,
        Err(error) => return Baseline::Refuse(format!("the clean copy cannot be read: {error}")),
    };
    let broken = match &recorded {
        Recorded::Whole => None,
        Recorded::Broken(why) => Some(why.clone()),
        Recorded::Unrecorded => {
            let end = chunks_end(&base);
            match (length(&resources_bak), length(&resources)) {
                (Some(have), _) if end > have => Some(format!(
                    "{bak_name} lists resource data up to byte {end}, {resources_bak_name} has {have} bytes"
                )),
                (None, _) => Some(format!("{resources_bak_name} is missing or is not a regular file")),
                _ => None,
            }
        }
    };

    let Some(live) = live else {
        // The game's header does not read: only the pair can mend it.
        return match broken {
            None => proven(game, &resources, None, &base, stem, live_is_last_output, &recorded),
            Some(why) => Baseline::Refuse(refusal(stem, &why, "cannot be read")),
        };
    };
    let derived = built_over(&live, &base);
    let same = derived && built_over(&base, &live) && same_bytes(&kfc, &bak);
    match broken {
        None if derived => return proven(game, &resources, Some(&live), &base, stem, live_is_last_output, &recorded),
        Some(why) if derived && !same => {
            return Baseline::Refuse(refusal(stem, &why, "carry mods built from it"));
        }
        _ => {}
    }
    // The pair is not the source of the game's files (or not whole while the game's header is its header): the game's
    // files are taken as the new clean copy, when they are a whole archive no pass of this runtime wrote.
    let why = match broken {
        Some(why) => format!("it is not whole ({why})"),
        None if newer(&kfc, &bak) => {
            "the game's files are newer than it and were not built from it (the game was updated, or its files were \
             verified in Steam)"
                .into()
        }
        None => "the game's files were not built from it".into(),
    };
    replacement(game, &resources, &live, stem, live_is_last_output, why)
}

/// Every path that takes a new baseline must prove the same facts, including missing/incompatible backups: the game's
/// files are a whole archive that no pass of this runtime wrote, and, where Steam's manifest of the installed build is
/// there to say so, the very files Steam installed (`steam_files.rs`). Files that Steam's manifest does not list as
/// they are were changed by some program since Steam wrote them, and are never a clean copy.
fn replacement(game: &Path, resources: &Path, live: &KFCFile, stem: &str, live_is_last_output: bool, why: String) -> Baseline {
    if live_is_last_output {
        return Baseline::Refuse(refusal(stem, &why, "are what ShroudForge's last start prepared"));
    }
    let Some(live_length) = length(resources) else {
        return Baseline::Refuse(refusal(stem, &why, "have no regular companion resource file"));
    };
    if chunks_end(&live) > live_length {
        return Baseline::Refuse(format!(
            "{why}; and the game's own {stem}.kfc lists resource data up to byte {}, its {stem}.kfc_resources has {} \
             bytes. Verify the game files in Steam (or update the server files with SteamCMD's validate), then start \
             again",
            chunks_end(&live),
            live_length
        ));
    }
    use shroudforge_game_assets::steam_files::{Installed, installed_files};
    match installed_files(game, stem) {
        Installed::Same { build } => Baseline::Retake(format!(
            "{why} (Steam's manifest of {} lists the game's files as they are: they are the ones Steam installed)",
            Installed::build_words(&build)
        )),
        Installed::Differs { build, what } => Baseline::Refuse(refusal(
            stem,
            &why,
            &format!("are not the files Steam installed for {} ({what})", Installed::build_words(&build)),
        )),
        // No manifest to compare with (a server installed with SteamCMD, a folder outside a Steam library): the
        // archive's own structure decides, as it did before Steam's word was read.
        Installed::Unknown(_) => Baseline::Retake(why),
    }
}

/// The plain words a refusal of a clean copy that is not the game's own begins with, for the player (Kiln's launcher
/// looks for them: kiln-manage `sf_startup.rs`).
pub const STALE_WORDS: &str = "still contain changes from a mod that isn't installed";

/// Programs that known mods create, and that are never in the game's own data: when a clean copy holds one, the copy
/// is not the game's own even where no Steam manifest is there to say so, and the refusal names it.
pub const KNOWN_LEFTOVERS: [(&str, &str); 2] = [
    (
        "a5c0de5a-1e00-4d0d-9a11-0000000a5000",
        "Auto Loot Plus's auto-smash program (it breaks props within 15 m of the player every second)",
    ),
    ("a5c0de5a-1e00-4d0d-9a11-0000000a5002", "Auto Loot Plus's auto-smash aura"),
];

/// The first known leftover the archive `header` lists, in words with its resource id.
fn leftover(header: &KFCFile) -> Option<String> {
    KNOWN_LEFTOVERS.iter().find_map(|(guid, what)| {
        let wanted = kfc::guid::Guid::parse(guid)?;
        header.resources().keys().iter().any(|id| id.guid() == wanted).then(|| format!("{what}, resource {guid}"))
    })
}

/// A whole pair that would go back over the game's files (see the module's text): it goes back when Steam's manifest of
/// the installed build lists it byte for byte, or when no manifest is there and it holds no known leftover. Otherwise
/// the game's files are the new clean copy when Steam's manifest lists them as they are (and no pass of this runtime
/// wrote them). When they are not, the start refuses only where the pair is proven to carry a mod's changes; without
/// that proof the pair goes back as before, with the doubt said.
fn proven(
    game: &Path,
    resources: &Path,
    live: Option<&KFCFile>,
    base: &KFCFile,
    stem: &str,
    live_is_last_output: bool,
    recorded: &Recorded,
) -> Baseline {
    use shroudforge_game_assets::steam_files::{self, Installed, installed_backups, installed_files};
    let whole = *recorded == Recorded::Whole;
    // the record was just checked against the backups' bytes: the SHA-1s it keeps stand for them
    let known = if whole { baseline_record::sha1s(game, stem) } else { [None, None] };
    let recorded = whole && known.iter().all(Option::is_some);
    let held = leftover(base).map(|found| format!("it holds {found}"));
    let (steam, proof) = match installed_backups(game, stem, known) {
        Installed::Same { .. } => return Baseline::Restore { recorded, doubt: None },
        Installed::Differs { build, what } => {
            // the resource file is Steam's of the installed build with more after it: a writer appended a mod's data
            let appended = || {
                let (_, [_, listed]) = steam_files::listed_files(game, stem)?;
                let resources_bak = game.join(format!("{stem}.kfc_resources.bak"));
                steam_files::extends(&resources_bak, &listed).ok()?.then(|| {
                    format!(
                        "its {stem}.kfc_resources.bak is the {stem}.kfc_resources Steam installed for {} with {} bytes \
                         more after it (a mod's resources)",
                        Installed::build_words(&build),
                        length(&resources_bak).unwrap_or(0).saturating_sub(listed.size)
                    )
                })
            };
            let proof = held.clone().or_else(appended);
            (Some(format!("{what} for {}", Installed::build_words(&build))), proof)
        }
        Installed::Unknown(_) if held.is_none() => return Baseline::Restore { recorded, doubt: None },
        Installed::Unknown(_) => (None, held),
    };
    let fits = live.is_some_and(|live| length(resources).is_some_and(|have| chunks_end(live) <= have));
    let live_words = match (live, live_is_last_output) {
        (None, _) => "cannot be read".to_string(),
        (Some(_), true) => "are what ShroudForge's last start built over it".to_string(),
        (Some(_), false) if !fits => format!("list more resource data than their {stem}.kfc_resources has"),
        // without a manifest the game's files cannot be shown to be Steam's either
        (Some(_), false) if steam.is_none() => {
            "cannot be shown to be the game's own either (no Steam manifest)".to_string()
        }
        (Some(_), false) => match installed_files(game, stem) {
            Installed::Same { build } => {
                let why = [steam.as_deref(), proof.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("; ");
                return Baseline::Retake(format!(
                    "it is not the game's own data ({why}); Steam's manifest of {} lists the game's files as they \
                     are: they are the ones Steam installed",
                    Installed::build_words(&build)
                ));
            }
            Installed::Differs { build, what } => {
                format!("are not the files Steam installed for {} either ({what})", Installed::build_words(&build))
            }
            Installed::Unknown(_) => "cannot be shown to be the game's own either (no Steam manifest)".to_string(),
        },
    };
    let Some(proof) = proof else {
        // Steam's manifest does not vouch for the pair, and nothing in it shows a mod's changes: as before this check
        return Baseline::Restore { recorded, doubt: steam };
    };
    let why = [steam.as_deref(), Some(proof.as_str())].into_iter().flatten().collect::<Vec<_>>().join("; ");
    let also = live
        .and_then(leftover)
        .map(|found| format!("; the game's current files hold {found}"))
        .unwrap_or_default();
    Baseline::Refuse(stale_refusal(stem, &why, &format!("{live_words}{also}")))
}

/// What a start says when the pair goes back with a doubt (`Baseline::Restore`'s `doubt`): why, and the one thing the
/// player does if a mod they removed still acts in the game.
pub fn doubt_words(stem: &str, doubt: &str) -> String {
    let cure = if stem == "enshrouded_server" {
        "update the server files with SteamCMD's validate (app_update 2278520 validate)"
    } else {
        "verify the game files in Steam (Properties > Installed Files > Verify integrity)"
    };
    format!(
        "ShroudForge: Steam's manifest does not list its clean copy of the game data ({stem}.kfc.bak, \
         {stem}.kfc_resources.bak) as the installed build's own ({doubt}), but nothing in it shows a mod's changes, so \
         it was used as before. If a mod you removed still acts in the game, {cure}, then start again"
    )
}

/// The refusal of a clean copy that is not the game's own, beside game files that are not either: the plain words and
/// what the player does first (Kiln's launcher cuts long words), then why.
fn stale_refusal(stem: &str, why: &str, live: &str) -> String {
    let what = if stem == "enshrouded_server" {
        format!(
            "Your server files {STALE_WORDS}. Update the server files with SteamCMD's validate (app_update 2278520 \
             validate), then start again."
        )
    } else {
        format!(
            "Your game files {STALE_WORDS}. Verify the game files in Steam (Properties > Installed Files > Verify \
             integrity), then start again."
        )
    };
    format!(
        "{what} (ShroudForge's clean copy of the game data, {stem}.kfc.bak and {stem}.kfc_resources.bak, is not the \
         game's own: {why}; and the game's current files {live}, so no clean copy can be made from them. Nothing was \
         changed.)"
    )
}

/// The text of a refusal: why the pair cannot go back, what the game's files are, and what the player does.
fn refusal(stem: &str, why: &str, live: &str) -> String {
    format!(
        "the clean copy of the game data ({stem}.kfc.bak, {stem}.kfc_resources.bak) cannot be used: {why}; and the \
         game's current files {live}, so no new copy can be made from them. Verify the game files in Steam (or update \
         the server files with SteamCMD's validate), then start again"
    )
}

/// The end of the last byte the header's resource chunks read from the resource file.
fn chunks_end(header: &KFCFile) -> u64 {
    header
        .resource_chunks()
        .iter()
        .map(|chunk| chunk.offset.saturating_add(chunk.compressed_size))
        .max()
        .unwrap_or(0)
}

fn length(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path).ok().filter(fs::Metadata::is_file).map(|metadata| metadata.len())
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// The game's header was written after the header backup (a copy keeps or takes the time of its writing).
fn newer(kfc: &Path, bak: &Path) -> bool {
    matches!((modified(kfc), modified(bak)), (Some(live), Some(base)) if live > base)
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// `outer` is `base` or was built over it: the same version tag, and `base`'s containers, resource chunks and
/// contents where `base` has them (an incremental write only appends containers and chunks and adds contents).
fn built_over(outer: &KFCFile, base: &KFCFile) -> bool {
    fn prefix<T>(base: &[T], outer: &[T], same: impl Fn(&T, &T) -> bool) -> bool {
        base.len() <= outer.len() && base.iter().zip(outer).all(|(a, b)| same(a, b))
    }
    outer.game_version() == base.game_version()
        && prefix(base.containers(), outer.containers(), |a, b| (a.size, a.count) == (b.size, b.count))
        && prefix(base.resource_chunks(), outer.resource_chunks(), |a, b| {
            (a.offset, a.size, a.compressed_size, a.uncompressed_offset, a.uncompressed_size)
                == (b.offset, b.size, b.compressed_size, b.uncompressed_offset, b.uncompressed_size)
        })
        && base.contents().len() <= outer.contents().len()
        && base.contents().iter().all(|(id, entry)| {
            outer.contents().get(id).is_some_and(|other| {
                (other.offset, other.flags, other.container_index)
                    == (entry.offset, entry.flags, entry.container_index)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kfc::{container::KFCWriter, guid::ContentHash, reflection::TypeRegistry};
    use std::{path::PathBuf, rc::Rc};

    const STEM: &str = "enshrouded";

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn folder(name: &str) -> Folder {
        let root = std::env::temp_dir().join(format!("sf-verify-baseline-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Folder(root)
    }

    fn options() -> kfc::container::KFCWriteOptions {
        kfc::container::KFCWriteOptions {
            overwrite_containers: true,
            truncate_containers: true,
            ..Default::default()
        }
    }

    /// A small archive of one game version in `dir`, holding one content of `data`.
    fn archive(dir: &Path, version: &str, data: &[u8]) {
        for extension in ["kfc", "kfc_resources"] {
            fs::write(dir.join(format!("{STEM}.{extension}")), []).unwrap();
        }
        let mut writer = KFCWriter::<Rc<KFCFile>, _>::new_with_options(
            dir,
            STEM,
            Rc::new(TypeRegistry::default()),
            version,
            options(),
        )
        .unwrap();
        writer.write_content(&ContentHash::from_data(data), data).unwrap();
        writer.finalize().unwrap();
    }

    /// What a pass leaves: the archive in `dir` built over its own header, with one more content.
    fn mod_over(dir: &Path, data: &[u8]) {
        let base = Rc::new(KFCFile::from_path(dir.join(format!("{STEM}.kfc")), false).unwrap());
        let mut writer = KFCWriter::new_incremental_with_options(
            dir,
            STEM,
            base,
            Rc::new(TypeRegistry::default()),
            options(),
        )
        .unwrap();
        writer.write_content(&ContentHash::from_data(data), data).unwrap();
        writer.finalize().unwrap();
    }

    fn back_up(dir: &Path) {
        for extension in ["kfc", "kfc_resources"] {
            fs::copy(dir.join(format!("{STEM}.{extension}")), dir.join(format!("{STEM}.{extension}.bak"))).unwrap();
        }
    }

    /// The game files of `from` become those of `to` (an update or Steam's file check writes them later).
    fn install(from: &Path, to: &Path) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if !name.ends_with(".bak") && entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), to.join(name)).unwrap();
            }
        }
    }

    #[test]
    fn a_whole_pair_goes_back_over_the_files_built_from_it() {
        let game = folder("restore");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        assert_eq!(check_working_baseline(&game.0, STEM, false), Baseline::Restore { recorded: false, doubt: None });
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"content a mod added");
        assert_eq!(check_working_baseline(&game.0, STEM, true), Baseline::Restore { recorded: true, doubt: None });
        fs::remove_file(game.0.join(format!("{STEM}.kfc.bak"))).unwrap();
        assert_eq!(check_working_baseline(&game.0, STEM, false), Baseline::Missing);
    }

    #[test]
    fn a_pair_older_than_the_game_files_is_replaced_not_restored() {
        let game = folder("stale");
        let update = folder("stale-update");
        archive(&game.0, "game 1", b"content before the update");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"content a mod added");
        // The update keeps the version tag; its archive is its own.
        archive(&update.0, "game 1", b"content after the update!");
        install(&update.0, &game.0);
        match check_working_baseline(&game.0, STEM, false) {
            Baseline::Retake(why) => assert!(why.contains("newer than it and were not built from it"), "{why}"),
            other => panic!("{other:?}"),
        }
        // Game files a pass of this runtime wrote are never the new copy.
        assert!(matches!(check_working_baseline(&game.0, STEM, true),
            Baseline::Refuse(why) if why.contains("are what ShroudForge's last start prepared")));
    }

    #[test]
    fn a_pair_that_is_not_whole_is_never_restored() {
        let game = folder("broken");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        // Another companion takes the place of this pair's (long enough for the header: only the record tells).
        fs::write(game.0.join(format!("{STEM}.kfc_resources.bak")), vec![1u8; 9000]).unwrap();
        // The game's files are the header backup's own: they become the new copy.
        match check_working_baseline(&game.0, STEM, false) {
            Baseline::Retake(why) => assert!(why.contains("it is not whole (enshrouded.kfc_resources.bak was replaced"), "{why}"),
            other => panic!("{other:?}"),
        }
        // Built from it, they carry mods: refused.
        mod_over(&game.0, b"content a mod added");
        match check_working_baseline(&game.0, STEM, false) {
            Baseline::Refuse(why) => {
                assert!(why.contains("carry mods built from it"), "{why}");
                assert!(why.contains("Verify the game files in Steam"), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pair_without_a_record_must_fit_its_companion() {
        let game = folder("legacy");
        let update = folder("legacy-update");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        // A companion too short for its header: what "failed to fill whole buffer" read.
        fs::write(game.0.join(format!("{STEM}.kfc_resources.bak")), []).unwrap();
        mod_over(&game.0, b"content a mod added");
        match check_working_baseline(&game.0, STEM, false) {
            Baseline::Refuse(why) => assert!(why.contains("enshrouded.kfc_resources.bak has 0 bytes"), "{why}"),
            other => panic!("{other:?}"),
        }
        archive(&update.0, "game 1", b"content after the update!");
        install(&update.0, &game.0);
        assert!(matches!(check_working_baseline(&game.0, STEM, false), Baseline::Retake(why) if why.contains("has 0 bytes")));
        // A whole game archive of another version is replaced by ShroudForge's own rule.
        archive(&update.0, "game 2", b"content of the next version");
        install(&update.0, &game.0);
        assert!(matches!(check_working_baseline(&game.0, STEM, false),
            Baseline::Retake(why) if why == "it is of game version game 1, the game's files are of game 2"));
    }

    #[test]
    fn a_missing_companion_is_not_borrowed_from_modded_live_files() {
        let game = folder("missing-companion");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        mod_over(&game.0, b"modded content");
        fs::remove_file(game.0.join(format!("{STEM}.kfc_resources.bak"))).unwrap();
        assert!(matches!(check_working_baseline(&game.0, STEM, true), Baseline::Refuse(_)));
    }

    #[test]
    fn an_incompatible_backup_does_not_make_damaged_live_files_clean() {
        let game = folder("incompatible-damaged");
        let update = folder("incompatible-update");
        archive(&game.0, "game 1", b"old content");
        back_up(&game.0);
        archive(&update.0, "game 2", b"new content");
        install(&update.0, &game.0);
        fs::remove_file(game.0.join(format!("{STEM}.kfc_resources"))).unwrap();
        assert!(matches!(check_working_baseline(&game.0, STEM, false), Baseline::Refuse(_)));
    }

    #[test]
    fn losing_the_header_backup_does_not_make_the_last_output_clean() {
        let game = folder("lost-header");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        mod_over(&game.0, b"modded content");
        fs::remove_file(game.0.join(format!("{STEM}.kfc.bak"))).unwrap();
        assert!(matches!(check_working_baseline(&game.0, STEM, true), Baseline::Refuse(_)));
    }

    #[test]
    fn a_companion_copy_failure_does_not_publish_only_the_baseline_header() {
        let game = folder("restore-copy-failure");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"modded content");
        let header = fs::read(game.0.join(format!("{STEM}.kfc"))).unwrap();
        assert_eq!(check_working_baseline(&game.0, STEM, true), Baseline::Restore { recorded: true, doubt: None });
        // A source becomes unavailable after validation, before the second copy (also possible with locks or I/O errors).
        let backup = game.0.join(format!("{STEM}.kfc_resources.bak"));
        fs::remove_file(&backup).unwrap();
        fs::create_dir(&backup).unwrap();
        assert!(!super::super::manage_asset_baseline::restore_checked(
            camino::Utf8Path::from_path(&game.0).unwrap(), STEM));
        assert!(fs::read(game.0.join(format!("{STEM}.kfc"))).unwrap() == header,
            "a failed pair restore must leave the previous live header in place");
    }

    /// The game folder of a Steam library (`<library>/steamapps/common/Enshrouded`), and the library.
    fn library(name: &str) -> (Folder, PathBuf) {
        let base = folder(name);
        let game = base.0.join("steamapps/common/Enshrouded");
        fs::create_dir_all(&game).unwrap();
        (base, game)
    }

    /// Steam's records of the build `build` listing the game files as they are now in `game`.
    fn steam_lists_the_game_files(base: &Folder, game: &Path, build: &str) {
        let files: Vec<(String, Vec<u8>)> = ["kfc", "kfc_resources"]
            .iter()
            .map(|extension| {
                let name = format!("{STEM}.{extension}");
                let data = fs::read(game.join(&name)).unwrap();
                (name, data)
            })
            .collect();
        let listed: Vec<(&str, &[u8])> = files.iter().map(|(name, data)| (name.as_str(), data.as_slice())).collect();
        shroudforge_game_assets::steam_files::fixture::install_steam_records(&base.0.join("steamapps"), build, &listed);
    }

    /// kiln-win1, 2026-11-25: the working backups of the build of 2026-10-20 beside the game files of 2026-11-04, which
    /// are byte for byte what Steam's manifest of the installed build lists.
    #[test]
    fn after_a_game_update_steams_manifest_proves_the_game_files_the_new_clean_copy() {
        let (base, game) = library("steam-same");
        let update = folder("steam-same-update");
        archive(&game, "1273043|2026-10-20", b"content before the update");
        back_up(&game);
        archive(&update.0, "1287369|2026-11-04", b"content after the update");
        install(&update.0, &game);
        steam_lists_the_game_files(&base, &game, "26430625");
        match check_working_baseline(&game, STEM, false) {
            Baseline::Retake(why) => {
                assert!(why.starts_with("it is of game version 1273043|2026-10-20, the game's files are of 1287369|2026-11-04"), "{why}");
                assert!(why.contains("Steam's manifest of build 26430625 lists the game's files as they are"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        // Steam's word never makes the last pass's output a clean copy.
        assert!(matches!(check_working_baseline(&game, STEM, true), Baseline::Refuse(_)));
    }

    /// The same update, and another program rewrote the game's header since (a whole archive of the new version that
    /// no pass of this runtime wrote): only Steam's manifest tells, and the start refuses instead of taking it.
    #[test]
    fn after_a_game_update_files_that_are_not_steams_are_never_the_new_clean_copy() {
        let (base, game) = library("steam-differs");
        let update = folder("steam-differs-update");
        let other = folder("steam-differs-other");
        archive(&game, "1273043|2026-10-20", b"content before the update");
        back_up(&game);
        let old_pair = (fs::read(game.join(format!("{STEM}.kfc.bak"))).unwrap(),
            fs::read(game.join(format!("{STEM}.kfc_resources.bak"))).unwrap());
        archive(&update.0, "1287369|2026-11-04", b"content after the update");
        install(&update.0, &game);
        steam_lists_the_game_files(&base, &game, "26430625");
        archive(&other.0, "1287369|2026-11-04", b"content another program wrote");
        install(&other.0, &game);
        match check_working_baseline(&game, STEM, false) {
            Baseline::Refuse(why) => {
                assert!(why.contains("are not the files Steam installed for build 26430625"), "{why}");
                assert!(why.contains("Verify the game files in Steam"), "{why}");
            }
            other => panic!("{other:?}"),
        }
        // A check changes nothing: the old pair is where it was.
        assert_eq!(fs::read(game.join(format!("{STEM}.kfc.bak"))).unwrap(), old_pair.0);
        assert_eq!(fs::read(game.join(format!("{STEM}.kfc_resources.bak"))).unwrap(), old_pair.1);
        // Without Steam's records the archive's own structure decides, as before.
        fs::remove_dir_all(base.0.join("depotcache")).unwrap();
        assert!(matches!(check_working_baseline(&game, STEM, false), Baseline::Retake(_)));
    }

    /// A first start (no backups yet) over game files that are not Steam's takes no copy of them.
    #[test]
    fn a_first_clean_copy_is_not_taken_from_files_that_are_not_steams() {
        let (base, game) = library("steam-first");
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        steam_lists_the_game_files(&base, &game, "26430625");
        assert_eq!(check_working_baseline(&game, STEM, false), Baseline::Missing);
        let other = folder("steam-first-other");
        archive(&other.0, "1287369|2026-11-04", b"content another program wrote");
        install(&other.0, &game);
        assert!(matches!(check_working_baseline(&game, STEM, false),
            Baseline::Refuse(why) if why.contains("are not the files Steam installed for build 26430625")));
    }

    /// What a pass leaves when one of its mods creates the resource `guid` (Auto Loot Plus's auto-smash program).
    fn mod_with_resource(dir: &Path, guid: &str, data: &[u8]) {
        // one resource type the writer can bundle the resource under
        let types: TypeRegistry = serde_json::from_str(&format!(
            r#"{{"version":"test","types":[{{"index":0,"name":"Program","impactName":"Program","qualifiedName":"Program",
            "size":0,"alignment":0,"elementAlignment":0,"fieldCount":0,"primitiveType":"NONE","flags":"",
            "nameHash":1,"impactHash":1,"qualifiedHash":{PROGRAM_TYPE},"internalHash":7}}]}}"#
        ))
        .unwrap();
        let base = Rc::new(KFCFile::from_path(dir.join(format!("{STEM}.kfc")), false).unwrap());
        let mut writer =
            KFCWriter::new_incremental_with_options(dir, STEM, base, Rc::new(types), options()).unwrap();
        let id = kfc::guid::ResourceId::new(kfc::guid::Guid::parse(guid).unwrap(), PROGRAM_TYPE, 0);
        writer.write_resource(&id, data).unwrap();
        writer.finalize().unwrap();
    }

    /// The type hash of the test's resource.
    const PROGRAM_TYPE: u32 = 0x5a5a_5a5a;

    /// Auto Loot Plus 1.1.8's auto-smash program (`impact/autosmash.impact`, `programGuid`).
    const AUTO_SMASH: &str = "a5c0de5a-1e00-4d0d-9a11-0000000a5000";

    /// HadToRegister, 2026-11-26: a clean copy taken from game files another loader had already patched (Auto Loot
    /// Plus's auto-smash program in them). The pair is whole (recorded), and the game's files are built over it, so it
    /// went back before every pass for weeks after the mod was removed: props broke on their own within 15 m. Steam's
    /// manifest of the installed build lists other bytes than the pair has: it is not the game's own, and the game's
    /// files (built over it) are not Steam's either, so the start refuses and says what the player does.
    #[test]
    fn a_clean_copy_that_carries_a_mods_changes_is_never_restored() {
        let (base, game) = library("stale-copy");
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        let vanilla = (fs::read(game.join(format!("{STEM}.kfc"))).unwrap(),
            fs::read(game.join(format!("{STEM}.kfc_resources"))).unwrap());
        steam_lists_the_game_files(&base, &game, "26430625");
        // Another loader writes a mod into the game's files; a first backup is then taken of them.
        mod_with_resource(&game, AUTO_SMASH, b"the auto-smash program");
        back_up(&game);
        baseline_record::record(&game, STEM).unwrap();
        let pair = (fs::read(game.join(format!("{STEM}.kfc.bak"))).unwrap(),
            fs::read(game.join(format!("{STEM}.kfc_resources.bak"))).unwrap());
        // Every later pass builds today's mods over that copy.
        mod_over(&game, b"content today's mods add");
        for last_output in [true, false] {
            match check_working_baseline(&game, STEM, last_output) {
                Baseline::Refuse(why) => {
                    assert!(why.starts_with("Your game files still contain changes from a mod that isn't installed. \
                        Verify the game files in Steam (Properties > Installed Files > Verify integrity), then start \
                        again."), "{why}");
                    assert!(why.contains("enshrouded.kfc.bak has other bytes than Steam's manifest lists"), "{why}");
                    assert!(why.contains("Auto Loot Plus"), "the known leftover is named: {why}");
                }
                other => panic!("{other:?}"),
            }
        }
        // A check changes nothing.
        assert!(fs::read(game.join(format!("{STEM}.kfc.bak"))).unwrap() == pair.0);
        assert!(fs::read(game.join(format!("{STEM}.kfc_resources.bak"))).unwrap() == pair.1);
        // Steam's file check: the game's files are Steam's again, and the copy is made anew from them.
        fs::write(game.join(format!("{STEM}.kfc")), &vanilla.0).unwrap();
        fs::write(game.join(format!("{STEM}.kfc_resources")), &vanilla.1).unwrap();
        assert!(matches!(check_working_baseline(&game, STEM, false),
            Baseline::Retake(why) if why.contains("Steam's manifest of build 26430625 lists the game's files as they are")));
    }

    /// The same copy beside game files that are Steam's and were built over it (it lists less than they do, as a copy
    /// of an older build with the same version tag would): Steam's files are the clean copy, the old pair is set aside.
    #[test]
    fn a_clean_copy_that_is_not_steams_is_retaken_from_steams_files() {
        let (base, game) = library("stale-copy-retake");
        // the copy: the game's header without its last content
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        back_up(&game);
        mod_over(&game, b"content of the build Steam installed after it");
        steam_lists_the_game_files(&base, &game, "26430625");
        match check_working_baseline(&game, STEM, false) {
            Baseline::Retake(why) => {
                assert!(why.contains("enshrouded.kfc.bak has other bytes than Steam's manifest lists"), "{why}");
                assert!(why.contains("lists the game's files as they are"), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// A clean copy Steam's manifest lists byte for byte goes back as before (and so does one where no manifest is
    /// there to ask: a SteamCMD server, a folder outside a Steam library), unless it holds a program a known mod made.
    #[test]
    fn a_clean_copy_that_is_steams_goes_back_and_one_with_a_known_leftover_does_not() {
        let (base, game) = library("steam-copy");
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        steam_lists_the_game_files(&base, &game, "26430625");
        back_up(&game);
        baseline_record::record(&game, STEM).unwrap();
        mod_over(&game, b"content today's mods add");
        assert!(matches!(check_working_baseline(&game, STEM, true), Baseline::Restore { .. }));

        let other = folder("no-steam-leftover");
        archive(&other.0, "game 1", b"vanilla content");
        mod_with_resource(&other.0, AUTO_SMASH, b"the auto-smash program");
        back_up(&other.0);
        baseline_record::record(&other.0, STEM).unwrap();
        mod_over(&other.0, b"content today's mods add");
        match check_working_baseline(&other.0, STEM, true) {
            Baseline::Refuse(why) => {
                assert!(why.starts_with("Your game files still contain changes from a mod that isn't installed."), "{why}");
                assert!(why.contains("Auto Loot Plus's auto-smash program"), "{why}");
                assert!(why.contains(AUTO_SMASH), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Steam's records of the build `build` listing the asset files of the folder `from` (another build's, or files
    /// that are not in the game folder at all).
    fn steam_lists_the_files_of(base: &Folder, from: &Path, build: &str) {
        let files: Vec<(String, Vec<u8>)> = ["kfc", "kfc_resources"]
            .iter()
            .map(|extension| {
                let name = format!("{STEM}.{extension}");
                let data = fs::read(from.join(&name)).unwrap();
                (name, data)
            })
            .collect();
        let listed: Vec<(&str, &[u8])> = files.iter().map(|(name, data)| (name.as_str(), data.as_slice())).collect();
        shroudforge_game_assets::steam_files::fixture::install_steam_records(&base.0.join("steamapps"), build, &listed);
    }

    /// Review (stale game data): Steam's manifest of the installed build can list other bytes than a clean copy has
    /// while nothing in the copy shows a mod's changes: Steam's appmanifest names a build whose files are not the ones in
    /// the folder (an update Steam has not finished, a game folder copied from another PC or library, an older tool's
    /// download). Refusing there would stop every ShroudForge mod on a guess, and Steam's file check may not even cure it.
    /// Such a copy goes back as before, and the start says why it is in doubt; only a copy that holds a known mod's
    /// program, or whose resource file is Steam's own with more data after it, is refused.
    #[test]
    fn a_clean_copy_steam_does_not_vouch_for_goes_back_when_nothing_in_it_shows_a_mods_changes() {
        let (base, game) = library("steam-doubt");
        let next = folder("steam-doubt-next");
        archive(&game, "1287369|2026-11-04", b"content of the build in the folder");
        back_up(&game);
        baseline_record::record(&game, STEM).unwrap();
        mod_over(&game, b"content today's mods add");
        // Steam's appmanifest names another build, whose files are not the ones in the folder
        archive(&next.0, "1287369|2026-11-04", b"content of the build Steam names");
        steam_lists_the_files_of(&base, &next.0, "26430625");
        for last_output in [true, false] {
            match check_working_baseline(&game, STEM, last_output) {
                Baseline::Restore { .. } => {}
                other => panic!("last output {last_output}: {other:?}"),
            }
        }
    }

    /// Review (stale game data): a clean copy whose resource file is the one Steam installed with more data after it
    /// (an archive writer only appends to it: a mod's resources) carries a mod's changes even when the mod is none Kiln
    /// knows by name. It is refused, and the refusal says what proves it.
    #[test]
    fn a_clean_copy_whose_resource_file_is_steams_with_more_after_it_is_refused() {
        let (base, game) = library("steam-extended");
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        mod_with_resource(&game, "5eed0000-0000-4000-8000-000000000001", b"a resource of the game's own");
        steam_lists_the_game_files(&base, &game, "26430625");
        // another loader adds a resource of a mod Kiln does not know, and the first copy is taken of that
        mod_with_resource(&game, "0dd00000-0000-4000-8000-000000000002", b"a resource some mod made");
        back_up(&game);
        baseline_record::record(&game, STEM).unwrap();
        mod_over(&game, b"content today's mods add");
        match check_working_baseline(&game, STEM, true) {
            Baseline::Refuse(why) => {
                assert!(why.starts_with("Your game files still contain changes from a mod that isn't installed."), "{why}");
                assert!(why.contains("its enshrouded.kfc_resources.bak is the enshrouded.kfc_resources Steam installed for \
                    build 26430625 with"), "{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Review (stale game data): a clean copy that is Steam's own, recorded by a runtime before the record kept SHA-1s
    /// (0.2.0-dev.31.12 to 31.15), goes back on the first start and is recorded again (read once), with or without a
    /// Steam manifest; the next start reads it no more.
    #[test]
    fn a_clean_copy_recorded_before_the_record_kept_sha1s_goes_back_and_is_recorded_again() {
        let (base, game) = library("old-record");
        archive(&game, "1287369|2026-11-04", b"content Steam installed");
        steam_lists_the_game_files(&base, &game, "26430625");
        back_up(&game);
        baseline_record::record(&game, STEM).unwrap();
        let path = baseline_record::record_path(&game, STEM);
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for key in ["header", "resources"] {
            old["files"][key].as_object_mut().unwrap().remove("sha1");
        }
        fs::write(&path, old.to_string()).unwrap();
        mod_over(&game, b"content today's mods add");
        assert_eq!(check_working_baseline(&game, STEM, true), Baseline::Restore { recorded: false, doubt: None });
        baseline_record::record(&game, STEM).unwrap();
        assert_eq!(check_working_baseline(&game, STEM, true), Baseline::Restore { recorded: true, doubt: None });
        // the same without a Steam manifest (a SteamCMD server)
        fs::write(&path, old.to_string()).unwrap();
        fs::remove_dir_all(base.0.join("depotcache")).unwrap();
        assert_eq!(check_working_baseline(&game, STEM, true), Baseline::Restore { recorded: false, doubt: None });
    }

    #[test]
    fn damaged_game_files_are_never_the_new_copy() {
        let game = folder("damaged");
        let update = folder("damaged-update");
        archive(&game.0, "game 1", b"content before the update");
        back_up(&game.0);
        archive(&update.0, "game 1", b"content after the update!");
        install(&update.0, &game.0);
        fs::write(game.0.join(format!("{STEM}.kfc_resources")), []).unwrap();
        assert!(matches!(check_working_baseline(&game.0, STEM, false),
            Baseline::Refuse(why) if why.contains("the game's own enshrouded.kfc lists resource data")));
    }

    // Kiln layer (KR-FTXE, Kiln 32.31 on a player's Windows 11): the restore's transaction published the pair, then its
    // emptied stage folder was "not empty" (os error 145: another program still held a deleted rollback copy), and the
    // restore was reported failed, so the start dropped every asset mod. `hold_stage` keeps a real folder in the stage:
    // the same OS error on Windows, ENOTEMPTY elsewhere.

    fn restore_checked(game: &Path) -> bool {
        super::super::manage_asset_baseline::restore_checked(camino::Utf8Path::from_path(game).unwrap(), STEM)
    }

    fn pair(game: &Path, suffix: &str) -> (Vec<u8>, Vec<u8>) {
        (
            fs::read(game.join(format!("{STEM}.kfc{suffix}"))).unwrap(),
            fs::read(game.join(format!("{STEM}.kfc_resources{suffix}"))).unwrap(),
        )
    }

    fn set_aside(game: &Path) -> Vec<PathBuf> {
        fs::read_dir(game)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&format!(".{STEM}.shroudforge-stage.stale-")))
            })
            .collect()
    }

    #[test]
    fn a_stage_that_stays_not_empty_after_the_restore_does_not_fail_it() {
        let game = folder("restore-stage-held");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"modded content");
        assert_ne!(pair(&game.0, ""), pair(&game.0, ".bak"));
        shroudforge_game_assets::transaction::fault::hold_stage(u32::MAX);
        let restored = restore_checked(&game.0);
        shroudforge_game_assets::transaction::fault::clear();
        assert!(restored, "the pair was published: the restore succeeded");
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
        assert!(!shroudforge_game_assets::transaction::directory(&game.0, STEM).exists());
        assert_eq!(set_aside(&game.0).len(), 1, "the held stage went aside, nothing in it deleted");
        // The next restore of a modded pair works as before.
        mod_over(&game.0, b"modded again");
        assert!(restore_checked(&game.0));
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
    }

    #[test]
    fn a_stage_that_is_not_empty_for_a_moment_is_waited_for() {
        let game = folder("restore-stage-moment");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"modded content");
        shroudforge_game_assets::transaction::fault::hold_stage(2);
        let restored = restore_checked(&game.0);
        shroudforge_game_assets::transaction::fault::clear();
        assert!(restored);
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
        assert!(!shroudforge_game_assets::transaction::directory(&game.0, STEM).exists());
        assert!(set_aside(&game.0).is_empty());
    }

    #[test]
    fn a_leftover_stage_of_an_interrupted_run_does_not_stop_the_restore() {
        let game = folder("restore-leftover-stage");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        mod_over(&game.0, b"modded content");
        // What a run left that ended after its publication, with a folder in its stage.
        let stage = shroudforge_game_assets::transaction::directory(&game.0, STEM);
        fs::create_dir_all(stage.join("held")).unwrap();
        fs::write(stage.join("held").join("keep"), b"kept").unwrap();
        fs::write(stage.join("completed.json"), b"[]").unwrap();
        assert!(restore_checked(&game.0));
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
        let aside = set_aside(&game.0);
        assert_eq!(aside.len(), 1);
        assert_eq!(fs::read(aside[0].join("held").join("keep")).unwrap(), b"kept");
        // Idempotent.
        assert!(restore_checked(&game.0));
        assert_eq!(set_aside(&game.0), aside);
    }

    // Kiln layer (KR-FTXE review): game files that are the clean copy byte for byte, while a change is still in flight
    // that cannot be undone now, are not taken for restored: the pass's own `begin` would undo that change later and
    // put its rollback copies (the modded files) back under the pass.
    #[test]
    fn a_clean_looking_pair_with_a_change_in_flight_is_not_taken_for_restored() {
        let game = folder("restore-in-flight");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        let stage = shroudforge_game_assets::transaction::directory(&game.0, STEM);
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("pending.json"), format!(r#"[["{STEM}.kfc",true]]"#)).unwrap();
        // Its rollback copy cannot be read as a file now (held, or damaged): the undo fails, and stays for later.
        fs::create_dir(stage.join(format!("{STEM}.kfc.rollback"))).unwrap();
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
        assert!(shroudforge_game_assets::transaction::in_flight(&game.0, STEM));
        assert!(!restore_checked(&game.0), "a change in flight is not a restored baseline");
        assert!(stage.join("pending.json").is_file(), "the journal stays for the next start");
        fs::remove_dir(stage.join(format!("{STEM}.kfc.rollback"))).unwrap();
        fs::write(stage.join(format!("{STEM}.kfc.rollback")), pair(&game.0, ".bak").0).unwrap();
        assert!(restore_checked(&game.0), "once the change can be undone, the restore goes on");
        assert!(!shroudforge_game_assets::transaction::in_flight(&game.0, STEM));
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
    }

    #[test]
    fn game_files_that_already_are_the_clean_copy_are_not_copied_again() {
        let game = folder("restore-same");
        archive(&game.0, "game 1", b"vanilla content");
        back_up(&game.0);
        baseline_record::record(&game.0, STEM).unwrap();
        // A transaction would remove its stage folder: none may run.
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = ran.clone();
        shroudforge_game_assets::transaction::fault::before_stage_removal_run(move |_| seen.set(true));
        let restored = restore_checked(&game.0);
        shroudforge_game_assets::transaction::fault::clear();
        assert!(restored);
        assert!(!ran.get(), "no transaction for a pair that is already the clean copy");
        assert_eq!(pair(&game.0, ""), pair(&game.0, ".bak"));
        assert_eq!(super::super::manage_asset_baseline::live_pair_is_baseline(&game.0, STEM), Ok(true));
        mod_over(&game.0, b"modded content");
        assert_eq!(super::super::manage_asset_baseline::live_pair_is_baseline(&game.0, STEM), Ok(false));
    }
}
