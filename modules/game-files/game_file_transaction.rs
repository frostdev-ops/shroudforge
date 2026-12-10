//! Recoverable publication for one parsed KFC file set.
//!
//! Mods only ever write into a private staging directory. `commit` publishes
//! the validated set; `recover` restores the previous complete set after an
//! interrupted publication.

use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

fn invalid() -> io::Error {
    io::Error::other("invalid ShroudForge asset transaction")
}

// Never follow operator/cache-controlled links while cleaning or restoring an interrupted transaction.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return Err(invalid());
                }
            }
            if meta.file_type().is_symlink() {
                return Err(invalid());
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn regular(path: &Path, required: bool) -> io::Result<()> {
    match metadata(path)? {
        Some(meta) if meta.is_file() => Ok(()),
        None if !required => Ok(()),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "missing transaction file",
        )),
        _ => Err(invalid()),
    }
}

fn stage_path(root: &Path, stem: &str) -> io::Result<PathBuf> {
    if stem.is_empty()
        || stem.len() > 128
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid());
    }
    let stage = directory(root, stem);
    if metadata(&stage)?.is_some_and(|meta| !meta.is_dir()) {
        return Err(invalid());
    }
    Ok(stage)
}

fn sync(path: &Path) -> io::Result<()> {
    fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

pub fn directory(root: &Path, stem: &str) -> PathBuf {
    root.join(format!(".{stem}.shroudforge-stage"))
}

fn valid_name(stem: &str, name: &str) -> bool {
    name == format!("{stem}.kfc")
        || name == format!("{stem}.kfc_resources")
        || name
            .strip_prefix(&format!("{stem}_"))
            .and_then(|value| value.strip_suffix(".dat"))
            .is_some_and(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
            })
}

fn records(stage: &Path, stem: &str) -> io::Result<Vec<(String, bool)>> {
    const MAX_JOURNAL: u64 = 8 * 1024 * 1024;
    let journal = stage.join("pending.json");
    regular(&journal, true)?;
    let mut bytes = Vec::new();
    fs::File::open(journal)?
        .take(MAX_JOURNAL + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL {
        return Err(invalid());
    }
    let records: Vec<(String, bool)> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let mut names = std::collections::HashSet::new();
    if records.len() > 16384
        || records
            .iter()
            .any(|(name, _)| !valid_name(stem, name) || !names.insert(name))
    {
        return Err(invalid());
    }
    Ok(records)
}

fn clean(stage: &Path) -> io::Result<()> {
    match metadata(stage)? {
        None => return Ok(()),
        Some(meta) if meta.is_dir() => {}
        _ => return Err(invalid()),
    }
    // Validate the complete directory before deleting its first file.
    let mut files = Vec::new();
    for entry in fs::read_dir(stage)? {
        let entry = entry?;
        regular(&entry.path(), true)?;
        files.push(entry.path());
    }
    for file in files {
        settled(|| match fs::remove_file(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        })?;
    }
    settled(|| {
        #[cfg(any(test, feature = "test-fixtures"))]
        fault::before_stage_removal(stage);
        fs::remove_dir(stage)
    })
}

/// Kiln layer (KR-FTXE, 0.2.0-dev.32.36): Windows keeps the name of a file deleted while another program still has it
/// open (an antivirus scanning the 200 MiB rollback copy a moment ago, a search indexer) until that program closes it,
/// so the folder it was in is not empty yet: `remove_dir` fails with ERROR_DIR_NOT_EMPTY (os error 145), and a file
/// held without delete sharing fails its own removal (5, 32). That passes in a moment, so the step is tried again for
/// up to about 1.3 s before its error stands.
fn settled(mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    const WAITS_MS: [u64; 7] = [10, 20, 40, 80, 160, 320, 640];
    let mut waits = WAITS_MS.iter();
    loop {
        match step() {
            Err(error) if passing(&error) => match waits.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(*ms)),
                None => return Err(error),
            },
            result => return result,
        }
    }
}

/// Whether `error` is one that another program's open handle causes and that goes when it closes it.
fn passing(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::DirectoryNotEmpty {
        return true;
    }
    // ERROR_ACCESS_DENIED (a delete-pending file), ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, ERROR_DIR_NOT_EMPTY
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145))
}

/// Kiln layer (KR-FTXE): the start of the name a stage that could not be removed is kept under.
fn set_aside_prefix(stem: &str) -> String {
    format!(".{stem}.shroudforge-stage.stale-")
}

/// Kiln layer (KR-FTXE): a stage that holds no change in flight (no `pending.json`: its change was published or undone)
/// but cannot be removed, such as a folder an interrupted run or another program left in it, or files another program
/// still holds, is moved aside under `.<stem>.shroudforge-stage.stale-<n>` with everything in it, so that the next
/// change gets a new stage. Nothing in it is deleted here, and nothing reads such a folder; `sweep` removes it once it
/// holds only ShroudForge's own files.
fn set_aside(root: &Path, stem: &str, stage: &Path) -> io::Result<()> {
    if metadata(&stage.join("pending.json"))?.is_some() {
        return Err(invalid());
    }
    let prefix = set_aside_prefix(stem);
    for n in 1..=64u32 {
        let aside = root.join(format!("{prefix}{n}"));
        if metadata(&aside)?.is_some() {
            continue;
        }
        return settled(|| fs::rename(stage, &aside));
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("64 stages are already set aside beside {}", stage.display()),
    ))
}

/// Kiln layer (KR-FTXE): removes stages set aside earlier that hold only regular files (ShroudForge's own: journals,
/// staged and rollback copies; `clean`'s rule). Anything else, a folder or a link, stays where it is. Best effort.
fn sweep(root: &Path, stem: &str) {
    let prefix = set_aside_prefix(stem);
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let is_aside = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()));
        if is_aside {
            let _ = clean(&entry.path());
        }
    }
}

/// Kiln layer (KR-FTXE): the stage holds no change in flight; it goes, or is set aside when it cannot go.
fn settle(root: &Path, stem: &str, stage: &Path) -> io::Result<()> {
    if let Err(error) = clean(stage) {
        set_aside(root, stem, stage).map_err(|aside| {
            io::Error::new(
                error.kind(),
                format!(
                    "remove ShroudForge's asset stage {}: {error}; it could not be set aside either: {aside}",
                    stage.display()
                ),
            )
        })?;
    }
    sweep(root, stem);
    Ok(())
}

/// Kiln layer (KR-FTXE): test faults, for the state another program's handle leaves on Windows.
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fault {
    use std::{cell::RefCell, path::Path};

    type Hook = Box<dyn FnMut(&Path)>;
    thread_local! {
        static BEFORE_STAGE_REMOVAL: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// `hook` runs on this thread before every attempt to remove an emptied stage folder, until `clear`.
    pub fn before_stage_removal_run(hook: impl FnMut(&Path) + 'static) {
        BEFORE_STAGE_REMOVAL.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub fn clear() {
        BEFORE_STAGE_REMOVAL.with(|slot| *slot.borrow_mut() = None);
    }

    pub(super) fn before_stage_removal(stage: &Path) {
        BEFORE_STAGE_REMOVAL.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook(stage);
            }
        });
    }

    /// The stage keeps a folder `held` in it (a real non-empty folder: os error 145 on Windows, ENOTEMPTY elsewhere)
    /// for the first `attempts` removals, then lets it go; `u32::MAX` keeps it.
    pub fn hold_stage(attempts: u32) {
        let mut seen = 0u32;
        before_stage_removal_run(move |stage| {
            let held = stage.join("held");
            if seen < attempts {
                seen += 1;
                let _ = std::fs::create_dir(&held);
            } else {
                let _ = std::fs::remove_dir(&held);
            }
        });
    }
}

fn replace(source: &Path, target: &Path) -> io::Result<()> {
    regular(source, true)?;
    regular(target, false)?;
    // Removing first leaves an open Windows file delete-pending and prevents
    // reuse of its path. A single replacement also preserves the old file when
    // publication fails, so recovery can be retried after a foreign lock closes.
    fs::rename(source, target).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "replace asset {} from {}: {error}",
                target.display(),
                source.display()
            ),
        )
    })
}

pub fn recover(root: &Path, stem: &str) -> io::Result<()> {
    let stage = stage_path(root, stem)?;
    if metadata(&stage.join("pending.json"))?.is_some() {
        let records = records(&stage, stem)?;
        regular(&stage.join("completed.json"), false)?;
        // Refuse every unsafe input before mutating any live asset.
        for (name, existed) in &records {
            regular(&root.join(name), false)?;
            if *existed {
                regular(&stage.join(format!("{name}.rollback")), true)?;
                regular(&stage.join(format!("{name}.restore")), false)?;
            }
        }
        for (name, existed) in records {
            let target = root.join(&name);
            if existed {
                let restore = stage.join(format!("{name}.restore"));
                fs::copy(stage.join(format!("{name}.rollback")), &restore)?;
                sync(&restore)?;
                replace(&restore, &target)?;
            } else if target.exists() {
                fs::remove_file(target)?;
            }
        }
        fs::rename(stage.join("pending.json"), stage.join("completed.json"))?;
    }
    // Kiln layer (KR-FTXE): nothing is in flight now, so a stage that cannot be removed no longer stops the next change.
    settle(root, stem, &stage)
}

pub fn begin(root: &Path, stem: &str) -> io::Result<PathBuf> {
    recover(root, stem)?;
    let stage = stage_path(root, stem)?;
    fs::create_dir(&stage)?;
    Ok(stage)
}

pub fn abort(root: &Path, stem: &str) -> io::Result<()> {
    recover(root, stem)
}

fn prepare(root: &Path, stem: &str) -> io::Result<Vec<(String, bool)>> {
    let stage = stage_path(root, stem)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&stage)? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|_| invalid())?;
        regular(&entry.path(), true)?;
        if !valid_name(stem, &name) {
            return Err(invalid());
        }
        regular(&root.join(&name), false)?;
        files.push(name);
        if files.len() > 16384 {
            return Err(invalid());
        }
    }

    // Publish the index last, after every referenced data file is in place.
    files.sort_by_key(|name| (name.ends_with(".kfc"), name.clone()));
    let mut records = Vec::new();
    for name in files {
        sync(&stage.join(&name))?;
        let target = root.join(&name);
        let existed = target.is_file();
        if existed {
            let rollback = stage.join(format!("{name}.rollback"));
            fs::copy(&target, &rollback)?;
            sync(&rollback)?;
        }
        records.push((name, existed));
    }

    let journal = stage.join("journal.tmp");
    fs::write(
        &journal,
        serde_json::to_vec(&records).map_err(|_| invalid())?,
    )?;
    sync(&journal)?;
    fs::rename(journal, stage.join("pending.json"))?;
    Ok(records)
}

pub fn commit(root: &Path, stem: &str) -> io::Result<()> {
    let stage = stage_path(root, stem)?;
    let records = prepare(root, stem)?;
    let publish = (|| {
        for (name, _) in records {
            replace(&stage.join(&name), &root.join(&name))?;
        }
        fs::rename(stage.join("pending.json"), stage.join("completed.json"))?;
        Ok::<_, io::Error>(())
    })();

    if let Err(error) = publish {
        if let Err(recovery_error) = recover(root, stem) {
            return Err(io::Error::new(
                error.kind(),
                format!("{error}; asset recovery also failed: {recovery_error}"),
            ));
        }
        return Err(error);
    }
    // Kiln layer (KR-FTXE, 0.2.0-dev.32.36): the set is published and the journal says so. Its removal was the commit's
    // error when it failed: on a player's Windows the emptied stage was not empty yet (os error 145: an antivirus still
    // held a rollback copy), the published baseline was reported as not restored, and every asset mod of the start was
    // dropped. What is left in the stage is finished work, which the next `recover` removes or sets aside.
    let _ = settle(root, stem, &stage);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!("shroudforge-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("game.kfc"), b"old-index").unwrap();
        fs::write(root.join("game.kfc_resources"), b"old-data").unwrap();
        root
    }

    fn remove_fixture(root: &Path) {
        for name in ["game.kfc", "game.kfc_resources", "game_123.dat"] {
            let path = root.join(name);
            if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn interrupted_publish_restores_previous_set() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        fs::write(stage.join("game.kfc_resources"), b"new-data").unwrap();
        fs::write(stage.join("game_123.dat"), b"new-content").unwrap();
        prepare(&root, "game").unwrap();
        replace(
            &stage.join("game.kfc_resources"),
            &root.join("game.kfc_resources"),
        )
        .unwrap();
        replace(&stage.join("game_123.dat"), &root.join("game_123.dat")).unwrap();
        recover(&root, "game").unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"old-index");
        assert_eq!(
            fs::read(root.join("game.kfc_resources")).unwrap(),
            b"old-data"
        );
        assert!(!root.join("game_123.dat").exists());
        remove_fixture(&root);
    }

    #[test]
    fn commit_publishes_complete_set() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        fs::write(stage.join("game.kfc_resources"), b"new-data").unwrap();
        commit(&root, "game").unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"new-index");
        assert_eq!(
            fs::read(root.join("game.kfc_resources")).unwrap(),
            b"new-data"
        );
        assert!(!stage.exists());
        remove_fixture(&root);
    }

    #[cfg(windows)]
    #[test]
    fn blocked_publication_preserves_live_file_and_can_recover_after_handle_closes() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        fs::write(stage.join("game.kfc_resources"), b"new-data").unwrap();
        // This is the same ordinary file handle retained by KFCCursor.
        let retained = fs::File::open(root.join("game.kfc_resources")).unwrap();
        let error = commit(&root, "game").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("game.kfc_resources"), "{error}");
        assert_eq!(
            fs::read(root.join("game.kfc_resources")).unwrap(),
            b"old-data"
        );
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"old-index");
        assert!(stage.join("pending.json").is_file());
        drop(retained);
        recover(&root, "game").unwrap();
        recover(&root, "game").unwrap();
        assert_eq!(
            fs::read(root.join("game.kfc_resources")).unwrap(),
            b"old-data"
        );
        assert!(!stage.exists());
        remove_fixture(&root);
    }

    #[test]
    fn failed_replacement_preserves_existing_target() {
        let root = fixture();
        let error = replace(&root.join("missing-staged-file"), &root.join("game.kfc")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"old-index");
        remove_fixture(&root);
    }

    #[cfg(unix)]
    #[test]
    fn linked_stage_cannot_delete_unrelated_files() {
        use std::os::unix::fs::symlink;
        let root = fixture();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"unrelated").unwrap();
        symlink(&outside, directory(&root, "game")).unwrap();
        assert!(recover(&root, "game").is_err());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"unrelated");
        assert!(begin(&root, "game").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn linked_recovery_inputs_preserve_live_assets_and_external_files() {
        use std::os::unix::fs::symlink;
        for name in ["pending.json", "game.kfc.rollback", "game.kfc.restore"] {
            let root = fixture();
            let stage = begin(&root, "game").unwrap();
            let external = root.join("external");
            fs::write(&external, b"unrelated").unwrap();
            fs::write(stage.join("pending.json"), br#"[["game.kfc",true]]"#).unwrap();
            fs::write(stage.join("game.kfc.rollback"), b"replacement").unwrap();
            let link = stage.join(name);
            if link.exists() {
                fs::remove_file(&link).unwrap();
            }
            symlink(&external, &link).unwrap();
            assert!(recover(&root, "game").is_err(), "{name}");
            assert_eq!(fs::read(&external).unwrap(), b"unrelated", "{name}");
            assert_eq!(
                fs::read(root.join("game.kfc")).unwrap(),
                b"old-index",
                "{name}"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn recovery_validates_the_complete_journal_before_replacing_assets() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc.rollback"), b"replacement").unwrap();
        fs::write(
            stage.join("pending.json"),
            br#"[["game.kfc",true],["../external",false]]"#,
        )
        .unwrap();
        assert!(recover(&root, "game").is_err());
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"old-index");
        fs::write(
            stage.join("pending.json"),
            br#"[["game.kfc",true],["game.kfc",false]]"#,
        )
        .unwrap();
        assert!(recover(&root, "game").is_err());
        assert!(begin(&root, "../game").is_err());
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"old-index");
        fs::remove_dir_all(root).unwrap();
    }

    // Kiln layer (KR-FTXE): a player's Windows 11 failed `remove_dir` on the emptied stage with "A pasta não está
    // vazia. (os error 145)" right after the pair was published; the restore was reported failed and every asset mod
    // was dropped. `fault::hold_stage` keeps a real folder in the stage, so the removal fails with the OS's own error
    // (145 on Windows, ENOTEMPTY elsewhere).

    /// The OS error a stage that is not empty gives on this system, as the player's log showed it.
    fn not_empty_error() -> io::Error {
        let root = std::env::temp_dir().join(format!("shroudforge-not-empty-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("held")).unwrap();
        let error = fs::remove_dir(&root).unwrap_err();
        fs::remove_dir_all(&root).unwrap();
        error
    }

    fn set_aside_dirs(root: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<_> = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".game.shroudforge-stage.stale-"))
            })
            .collect();
        dirs.sort();
        dirs
    }

    #[test]
    fn the_condition_is_the_players_error() {
        let error = not_empty_error();
        assert_eq!(error.kind(), io::ErrorKind::DirectoryNotEmpty, "{error}");
        #[cfg(windows)]
        assert_eq!(error.raw_os_error(), Some(145), "{error}");
        assert!(passing(&error));
    }

    #[test]
    fn a_stage_that_is_not_empty_for_a_moment_is_removed_after_the_commit() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        fs::write(stage.join("game.kfc_resources"), b"new-data").unwrap();
        // Another program holds what was deleted for the first three removals.
        fault::hold_stage(3);
        let committed = commit(&root, "game");
        fault::clear();
        committed.unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"new-index");
        assert_eq!(fs::read(root.join("game.kfc_resources")).unwrap(), b"new-data");
        assert!(!stage.exists());
        assert!(set_aside_dirs(&root).is_empty());
        remove_fixture(&root);
    }

    #[test]
    fn a_published_set_stays_published_when_its_stage_cannot_be_removed() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        fs::write(stage.join("game.kfc_resources"), b"new-data").unwrap();
        fault::hold_stage(u32::MAX);
        let committed = commit(&root, "game");
        fault::clear();
        committed.expect("the removal of a finished stage is not the commit's error");
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"new-index");
        assert_eq!(fs::read(root.join("game.kfc_resources")).unwrap(), b"new-data");
        // The stage went aside whole, so the next change has its own; nothing of the held folder was deleted.
        assert!(!stage.exists());
        let aside = set_aside_dirs(&root);
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert!(aside[0].join("held").is_dir());
        assert!(!aside[0].join("pending.json").exists());

        // The next change works, and later undoes nothing of the first.
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"newer-index").unwrap();
        commit(&root, "game").unwrap();
        recover(&root, "game").unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"newer-index");
        assert_eq!(fs::read(root.join("game.kfc_resources")).unwrap(), b"new-data");
        assert_eq!(set_aside_dirs(&root), aside, "a folder that is not ShroudForge's file stays");

        // Once the other program lets go, the set-aside stage goes with the next change.
        fs::remove_dir(aside[0].join("held")).unwrap();
        recover(&root, "game").unwrap();
        assert!(set_aside_dirs(&root).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_leftover_stage_of_an_interrupted_run_does_not_stop_the_next_change() {
        let root = fixture();
        // A run that ended after its publication: the journal says completed, the rollback copy and a folder remain.
        let stage = directory(&root, "game");
        fs::create_dir_all(stage.join("leftover")).unwrap();
        fs::write(stage.join("leftover").join("keep"), b"not ShroudForge's to delete").unwrap();
        fs::write(stage.join("completed.json"), br#"[["game.kfc",true]]"#).unwrap();
        fs::write(stage.join("game.kfc.rollback"), b"old-index").unwrap();

        let stage = begin(&root, "game").expect("a leftover stage without a change in flight is set aside");
        assert!(stage.is_dir());
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 0, "the new stage is empty");
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        commit(&root, "game").unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"new-index");
        assert_eq!(fs::read(root.join("game.kfc_resources")).unwrap(), b"old-data");
        let aside = set_aside_dirs(&root);
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(fs::read(aside[0].join("leftover").join("keep")).unwrap(), b"not ShroudForge's to delete");

        // Idempotent: more recoveries change nothing.
        recover(&root, "game").unwrap();
        recover(&root, "game").unwrap();
        assert_eq!(fs::read(root.join("game.kfc")).unwrap(), b"new-index");
        assert_eq!(set_aside_dirs(&root), aside);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_change_in_flight_is_never_set_aside() {
        let root = fixture();
        let stage = begin(&root, "game").unwrap();
        fs::write(stage.join("game.kfc"), b"new-index").unwrap();
        prepare(&root, "game").unwrap();
        replace(&stage.join("game.kfc"), &root.join("game.kfc")).unwrap();
        // Its rollback copy cannot be read as a file: the change cannot be undone now, so it stays for later.
        fs::remove_file(stage.join("game.kfc.rollback")).unwrap();
        fs::create_dir(stage.join("game.kfc.rollback")).unwrap();
        assert!(begin(&root, "game").is_err());
        assert!(stage.join("pending.json").is_file());
        assert!(set_aside_dirs(&root).is_empty());
        assert!(set_aside(&root, "game", &stage).is_err());
        assert!(stage.join("pending.json").is_file());
        fs::remove_dir_all(root).unwrap();
    }
}
