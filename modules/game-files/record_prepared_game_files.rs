// SPDX-License-Identifier: MIT
//! Kiln layer: the record of what the last startup asset pass left in the game folder.
//!
//! ShroudForge skipped a start's asset pass when state.json "assets" said `applied` with the
//! current preparation fingerprint (the enabled pregame packages, their files, the executable's
//! size and time). Two gaps made that guard both too weak and too strict:
//! - Nothing checked the game's own files. Another loader (kiln-eml, EML), Steam's file check or a
//!   restore could replace `<stem>.kfc` after the pass, and the record still said `applied`.
//! - A pregame package with the `export` capability (exports are on by default) forced the whole
//!   restore-and-commit on every start, because nothing said whether its exports were still there.
//!   On a Steam Deck that was over two minutes per start (dev29 inbox 50, 2026-11-17 report).
//!
//! This record closes both, the way kiln-eml's file cache does for its own runs (size, last-write
//! time and a content hash, recorded after the run and compared at the next start): it is written
//! next to the working backup (`<stem>.kfc.prepared.json`) after a pass succeeded, removed before a
//! pass starts, and the pass is skipped only when everything in it is still what it was:
//! - the preparation fingerprint and the export switch the pass ran with,
//! - Steam's build id of the installation, when Steam's manifest is there,
//! - `<stem>.kfc` (size, time, SHA-256 of all of it: about 9 MB) and `<stem>.kfc_resources` (size,
//!   time, SHA-256 of its first and last MiB: about 200 MB is too much to read every start),
//! - both working backups (size and time),
//! - while exports are on: what the pass's packages used in the export folder, and
//!   nothing else there (scheme 2, 0.2.0-dev.31.12). The pass notes every path it wrote, read,
//!   looked for, renamed, copied or deleted through the export API, and every folder it listed
//!   (`ExportTouches`); the record keeps each one's state: a file's size and SHA-256 (of its first
//!   and last MiB plus its time when it is over 16 MiB), a folder, nothing there, or a listed
//!   folder's names; a link by where it leads and what is there, as the export API follows links.
//!   A pass that used a path the record cannot name leaves no record. Pregame exporters are not
//!   scoped to a folder of their own: they write flat files at the top of the export folder (XHL
//!   Area Harvest, Auto Loot Plus) as well as folders
//!   (Unified EML Tweaks), and runtime mods write next to them while the game runs (Unified Tweaks
//!   Live, World Editor, native DLLs, diagnostics). Scheme 1 listed the whole export folder, so any
//!   such runtime write ran the whole pass again at the next start (an 11-minute start with the
//!   Beastmaster packs, player report 2026-11-25).
//! - scheme 3 (0.2.0-dev.31.next): the same, from a pass that proved its clean copy (see `SCHEME`).
//!
//! Since 0.2.0-dev.32.1 the export part also names the files the pass wrote and left
//! (`exports.written`; still scheme 3, so kiln-eml's proof of hosted output reads it as before), and a
//! start that skips the pass gives them its own last-write time (`reuse`), as a pass of that start
//! would: a native DLL may trust an export only when it was written in its own launch (Unified EML
//! Tweaks' `ut_native.dll`). A record without that list runs the pass once when its pass used a path
//! of the export folder.
//!
//! Anything that cannot be read, a record of another scheme, or any difference means "apply".

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Scheme 3 (stale game data, 0.2.0-dev.31.next): written only by passes whose clean copy was asked about Steam's
/// manifest before it went back (`mod-runtime/startup/verify_working_baseline.rs`). A pass of scheme 2 (0.2.0-dev.31.12
/// to 31.15) restored any whole pair the game's files were built from, also one that carried an uninstalled mod's
/// changes; its record does not let a start skip that check, so the first start of this runtime runs its pass once.
const SCHEME: &str = "kiln-sf-prepared 3";
/// Schemes whose `files.kfc` is that of this one: `left_live_header` still reads them.
const LIVE_HEADER_SCHEMES: [&str; 3] = [SCHEME, "kiln-sf-prepared 2", "kiln-sf-prepared 1"];
/// The part of `<stem>.kfc_resources` hashed at each end.
const EDGE: u64 = 1 << 20;
/// A pass that used more paths of the export folder than this is not recorded: the next start
/// runs the pass as before.
const MAX_EXPORT_ENTRIES: usize = 50_000;
/// An export file larger than this is known by its size, time and the SHA-256 of its first and
/// last `EDGE` bytes instead of all of it.
const WHOLE_EXPORT_HASH: u64 = 16 << 20;

/// What the pass ran with, besides the game files.
pub struct PassInputs<'a> {
    /// `shroudforge_package::prepared::fingerprint` of the plan the pass applied.
    pub fingerprint: &'a str,
    /// loader config `exports.enabled` at the pass.
    pub exports_enabled: bool,
    /// The export folder, while exports are on (`exports.enabled`). Every pregame package may use
    /// the export API then, with the `export` capability or without it (the API checks the switch).
    /// Only what the pass used there (`ExportTouches`) is recorded and compared.
    pub exporters: Option<&'a Path>,
}

/// How the pass used a path below the export folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    /// A file the pass wrote, read, looked for, renamed, copied or deleted.
    Path,
    /// A folder the pass listed.
    Listing,
}

/// What the startup pass did in the export folder through ShroudForge's export API (`io.export`,
/// `io.export_exists`, `io.read_export_to_string`, `io.export_list`, `io.export_rename`,
/// `io.export_copy`, `io.export_delete`): the paths relative to the export folder, `/` between
/// their parts. The loader hands one to the pass (`RunOptions::export_touches`) and records it.
#[derive(Clone, Debug, Default)]
pub struct ExportTouches(Arc<Mutex<Noted>>);

#[derive(Debug, Default)]
struct Noted {
    touched: BTreeSet<(Touch, String)>,
    /// 0.2.0-dev.32.1: the files the pass left with a last-write time of its own start (`wrote`,
    /// `copied`, `renamed`, `deleted`), which a reused pass gives the time of its start (`reuse`).
    written: BTreeSet<String>,
    /// Kiln review: the pass used a path the record cannot name (a part with `:`, such as an NTFS
    /// stream): `record` then writes no record, so the next start runs the pass.
    unnamed: bool,
}

impl ExportTouches {
    /// A path the pass wrote, read, looked for, renamed, copied or deleted.
    pub fn path(&self, relative: &str) {
        self.add(Touch::Path, relative);
    }

    /// A file the pass wrote (`io.export`, once the file is written): its last-write time is the
    /// pass's.
    pub fn wrote(&self, relative: &str) {
        self.change(&[relative], |written, names| {
            written.insert(names[0].clone());
        });
    }

    /// A file the pass copied (`io.export_copy`, once the copy is made): the copy has its source's
    /// last-write time (Windows' CopyFile keeps it), so it is the pass's when the source is.
    pub fn copied(&self, from: &str, to: &str) {
        self.change(&[from, to], |written, names| {
            if written.contains(&names[0]) {
                written.insert(names[1].clone());
            } else {
                written.remove(&names[1]);
            }
        });
    }

    /// A file the pass renamed (`io.export_rename`, once it has its new name): it keeps its
    /// last-write time.
    pub fn renamed(&self, from: &str, to: &str) {
        self.change(&[from, to], |written, names| {
            if written.remove(&names[0]) {
                written.insert(names[1].clone());
            } else {
                written.remove(&names[1]);
            }
        });
    }

    /// A file the pass deleted (`io.export_delete`, once it is gone).
    pub fn deleted(&self, relative: &str) {
        self.change(&[relative], |written, names| {
            written.remove(&names[0]);
        });
    }

    /// The files the pass left as it wrote them in this start, as the export folder names them.
    pub fn written(&self) -> BTreeSet<String> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .written
            .clone()
    }

    /// `apply` to the written files with `paths` as the record names them; a path it cannot name
    /// leaves no record, as in `add`.
    fn change(&self, paths: &[&str], apply: impl FnOnce(&mut BTreeSet<String>, &[String])) {
        let mut noted = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match paths
            .iter()
            .map(|path| normalized(path))
            .collect::<Option<Vec<_>>>()
        {
            Some(names) => {
                // what the pass changed it also used
                for name in &names {
                    noted.touched.insert((Touch::Path, name.clone()));
                }
                apply(&mut noted.written, &names)
            }
            None => noted.unnamed = true,
        }
    }

    /// A folder the pass listed (`""` is the export folder itself).
    pub fn listing(&self, relative: &str) {
        self.add(Touch::Listing, relative);
    }

    fn add(&self, touch: Touch, relative: &str) {
        let mut noted = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match normalized(relative) {
            Some(relative) => {
                noted.touched.insert((touch, relative));
            }
            None => noted.unnamed = true,
        }
    }

    /// Everything noted so far.
    pub fn touched(&self) -> BTreeSet<(Touch, String)> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .touched
            .clone()
    }

    /// Whether the pass used a path that is not in `touched` because the record cannot name it.
    fn unnamed(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .unnamed
    }
}

/// A relative path's parts joined with `/`; None for a path that leaves the export folder.
fn normalized(relative: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in relative.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            part if part.contains(':') => return None,
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// `<game>/<stem>.kfc.prepared.json`, beside `<stem>.kfc.bak`.
pub fn record_path(root: &Path, file_name: &str) -> PathBuf {
    root.join(format!("{file_name}.kfc.prepared.json"))
}

/// Removes the record. Called before a pass changes the game files, so an interrupted pass never
/// leaves a record that describes files that are no longer there.
pub fn forget(root: &Path, file_name: &str) -> Result<(), String> {
    match fs::remove_file(record_path(root, file_name)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "{}: {error}",
            record_path(root, file_name).display()
        )),
    }
}

/// Writes the record of the files as they are now (after a successful pass), with what the pass
/// used in the export folder (`touches`, read only when `inputs.exporters` is set). Flushed and
/// renamed like the state file.
pub fn record(
    root: &Path,
    file_name: &str,
    inputs: &PassInputs,
    touches: &ExportTouches,
) -> Result<(), String> {
    let touched = touches.touched();
    if touches.unnamed() {
        return Err("the pass used a path of the export folder the record cannot name".into());
    }
    if touched.len() > MAX_EXPORT_ENTRIES {
        return Err(format!(
            "the pass used more than {MAX_EXPORT_ENTRIES} paths of the export folder"
        ));
    }
    let stamp = capture(root, file_name, inputs, &touched, &touches.written())?;
    crate::config::write_json(&record_path(root, file_name), &stamp)
}

/// `Ok` when the record is there and every part of it still holds; otherwise `Err` says what did
/// not. Whatever cannot be read or checked is an `Err` too: the caller then applies the asset mods
/// as before. A check never changes anything; a start that skips the pass calls `reuse`.
pub fn current(root: &Path, file_name: &str, inputs: &PassInputs) -> Result<(), String> {
    held(root, file_name, inputs).map(|_| ())
}

/// 0.2.0-dev.32.1: a start that skips the pass because its record holds (`current`) leaves the
/// export folder as a pass of this start would: each file the pass wrote and left (`written`), whose
/// content `current` has just found unchanged, gets this start's time as its last-write time. A pass
/// writes them during the start, and a native DLL can trust an export only when it was written in its
/// own launch: Unified EML Tweaks' `ut_native.dll` compares the last-write time of
/// `unified-tweaks/pickaxe-fade.txt` and `unified-tweaks/user-settings.json` with its process's
/// creation time, and called them "from an earlier launch" on every start that reused the pass.
/// Files the pass only read or looked for, and everything else of the export folder, keep their time.
/// The record holds a file over 16 MiB by its time too, so it takes the new time of such a file. Only
/// the time is set (`for_time`), so a read-only file takes it too.
///
/// `Ok` names the files given the time; `Err` (the record does not hold, or a file could not take the
/// time) means the caller runs the pass, as for `current`.
pub fn reuse(root: &Path, file_name: &str, inputs: &PassInputs) -> Result<Vec<String>, String> {
    let held = held(root, file_name, inputs)?;
    let Some(dir) = inputs.exporters else {
        return Ok(Vec::new());
    };
    let now = SystemTime::now();
    let mut given = Vec::new();
    let mut timed = false;
    for relative in &held.written {
        let path = below(dir, relative);
        let metadata = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            // nothing the pass left there (`current` found it as the pass left it)
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{relative}: {error}")),
        };
        for_time(&path)
            .and_then(|file| file.set_modified(now))
            .map_err(|error| format!("{relative} could not take this start's time: {error}"))?;
        timed |= metadata.len() > WHOLE_EXPORT_HASH;
        given.push(relative.clone());
    }
    if timed {
        // recorded again as it is now: `held` has just found it as recorded, but for these times
        let mut recorded = held.recorded;
        recorded["exports"]["touched"] = Value::from(export_state(dir, &held.touched)?);
        crate::config::write_json(&record_path(root, file_name), &recorded)?;
    }
    Ok(given)
}

/// `path` opened for its time only: on Windows with FILE_WRITE_ATTRIBUTES alone, which a read-only
/// file allows (clearing the attribute needs it too) and no other process's sharing mode refuses; on
/// Unix for reading (a time is its owner's to set, whatever the mode). Opening it for writing, as a
/// write would, failed for a read-only export, and the pass that then ran failed to write it, and its
/// package with it, on every start.
fn for_time(path: &Path) -> std::io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        fs::File::options()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        fs::File::options().read(true).open(path)
    }
}

/// A record that holds: what it says, and what its pass used and wrote in the export folder.
struct Held {
    recorded: Value,
    touched: BTreeSet<(Touch, String)>,
    written: BTreeSet<String>,
}

fn held(root: &Path, file_name: &str, inputs: &PassInputs) -> Result<Held, String> {
    let path = record_path(root, file_name);
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let recorded: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    if recorded["scheme"] != SCHEME {
        return Err("the record is of another scheme".into());
    }
    // the paths the last pass used in the export folder, to be looked at again, and the files it wrote
    let (touched, written) = match (&inputs.exporters, recorded_touches(&recorded["exports"])) {
        (None, _) => (BTreeSet::new(), BTreeSet::new()),
        (Some(_), Some(touched)) => {
            let written = recorded_written(&recorded["exports"], &touched)?;
            (touched, written)
        }
        (Some(_), None) => return Err("exports differs from the last pass".into()),
    };
    let now = capture(root, file_name, inputs, &touched, &written)?;
    for key in [
        "scheme",
        "target",
        "fingerprint",
        "exportsEnabled",
        "build",
        "files",
        "exports",
    ] {
        if compared(&recorded, key) != compared(&now, key) {
            return Err(format!("{key} differs from the last pass"));
        }
    }
    Ok(Held {
        recorded,
        touched,
        written,
    })
}

/// The part of a record `held` compares: of the export part its state (`touched`); which files the
/// pass wrote is the record's own word (`recorded_written`), not a state.
fn compared<'a>(record: &'a Value, key: &str) -> Option<&'a Value> {
    match key {
        "exports" => record.get(key).and_then(|exports| exports.get("touched")),
        key => record.get(key),
    }
}

/// Whether the live `<stem>.kfc` is the header the last successful pass left (its size and whole
/// SHA-256, as the record holds them). The working baseline check reads it before the next pass
/// removes the record: game files that a pass of this runtime wrote are never taken for a clean copy.
pub fn left_live_header(root: &Path, file_name: &str) -> bool {
    let Ok(bytes) = fs::read(record_path(root, file_name)) else {
        return false;
    };
    let Ok(recorded) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    if !LIVE_HEADER_SCHEMES
        .iter()
        .any(|scheme| recorded["scheme"] == *scheme)
        || recorded["target"] != file_name
    {
        return false;
    }
    let Ok(live) = with_hash(&root.join(format!("{file_name}.kfc")), None) else {
        return false;
    };
    let then = &recorded["files"]["kfc"];
    then["size"] == live["size"] && then["sha256"].is_string() && then["sha256"] == live["sha256"]
}

/// Kiln layer (0.2.0-dev.32.25, `shroudforge_restore_clean`): `Ok` when the live pair is the output the last successful
/// pass left over the backups present, as its record holds them: the header by its size and whole SHA-256, the resource
/// file by its size, last-write time and the SHA-256 of its ends, each backup by its size and last-write time, and
/// Steam's build id. `Err` says what does not hold, in words. Nothing is written.
pub fn proves_live_output(root: &Path, file_name: &str) -> Result<(), String> {
    let path = record_path(root, file_name);
    let recorded: Value = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|recorded: &Value| {
            LIVE_HEADER_SCHEMES.iter().any(|scheme| recorded["scheme"] == *scheme) && recorded["target"] == file_name
        })
        .ok_or_else(|| format!("there is no record of the output of ShroudForge's last startup pass ({})", path.display()))?;
    let file = |suffix: &str| root.join(format!("{file_name}.{suffix}"));
    let (then, header) = (&recorded["files"], with_hash(&file("kfc"), None)?);
    if !then["kfc"]["sha256"].is_string() || (&then["kfc"]["size"], &then["kfc"]["sha256"]) != (&header["size"], &header["sha256"]) {
        return Err(format!("the game's {file_name}.kfc is not the one ShroudForge's last startup pass left: another \
            program changed the game data since"));
    }
    // Resource proof: size, full-precision mtime and SHA-256 of the first/last MiB, plus the backup identities and
    // Steam build id below. Normal writers change size or mtime; a middle-only edit preserving both is not detected
    // and is out of scope (coordinator decision, 2026-12-06), avoiding a whole-archive read on each modded start.
    if then["kfcResources"] != with_hash(&file("kfc_resources"), Some(EDGE))? {
        return Err(format!("the game's {file_name}.kfc_resources changed since ShroudForge's last startup pass"));
    }
    if then["kfcBackup"] != identity(&file("kfc.bak"))? || then["kfcResourcesBackup"] != identity(&file("kfc_resources.bak"))? {
        return Err(format!("its clean copy ({file_name}.kfc.bak, {file_name}.kfc_resources.bak) changed since \
            ShroudForge's last startup pass"));
    }
    let build = steam_build(root, file_name);
    if recorded["build"] != build {
        return Err(format!("the game was updated since ShroudForge's last startup pass (Steam build {}, now {build})",
            recorded["build"]));
    }
    Ok(())
}

fn capture(
    root: &Path,
    file_name: &str,
    inputs: &PassInputs,
    touched: &BTreeSet<(Touch, String)>,
    written: &BTreeSet<String>,
) -> Result<Value, String> {
    let file = |suffix: &str| root.join(format!("{file_name}.{suffix}"));
    Ok(json!({
        "scheme": SCHEME,
        "target": file_name,
        "fingerprint": inputs.fingerprint,
        "exportsEnabled": inputs.exports_enabled,
        "build": steam_build(root, file_name),
        "files": {
            "kfc": with_hash(&file("kfc"), None)?,
            "kfcResources": with_hash(&file("kfc_resources"), Some(EDGE))?,
            "kfcBackup": identity(&file("kfc.bak"))?,
            "kfcResourcesBackup": identity(&file("kfc_resources.bak"))?,
        },
        "exports": match inputs.exporters {
            Some(dir) => json!({"touched": export_state(dir, touched)?, "written": written}),
            None => Value::Null,
        },
    }))
}

fn modified_nanos(metadata: &fs::Metadata) -> Result<String, String> {
    let time = metadata.modified().map_err(|error| error.to_string())?;
    // Keep all subsecond precision exposed by metadata on Windows and Unix; never round to seconds.
    // Before 1970 or unreadable: no stamp to trust.
    let since = time
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    Ok(since.as_nanos().to_string())
}

/// Size and last-write time of a regular file; a missing file is recorded as missing.
pub(crate) fn identity(path: &Path) -> Result<Value, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(json!({
            "size": metadata.len(),
            "modified": modified_nanos(&metadata)?,
        })),
        Ok(_) => Err(format!("{} is not a regular file", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// `identity` plus a SHA-256 of the whole file, or of its first and last `edge` bytes.
pub(crate) fn with_hash(path: &Path, edge: Option<u64>) -> Result<Value, String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hash = Sha256::new();
    let mut take = |file: &mut fs::File, mut left: u64| -> Result<(), String> {
        let mut buffer = vec![0u8; 1 << 16];
        while left > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let count = file
                .read(&mut buffer[..want])
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
            left -= count as u64;
        }
        Ok(())
    };
    let length = metadata.len();
    match edge {
        // Large files use only their ends; the full-precision mtime below detects middle-only edits unless the
        // writer preserves both size and mtime, which is outside the resource proof's scope.
        Some(edge) if length > edge * 2 => {
            take(&mut file, edge)?;
            file.seek(SeekFrom::End(-(edge as i64)))
                .map_err(|error| format!("{}: {error}", path.display()))?;
            take(&mut file, edge)?;
        }
        _ => take(&mut file, length)?,
    }
    // The file must not have changed while it was read.
    let after = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if after.len() != length || modified_nanos(&after)? != modified_nanos(&metadata)? {
        return Err(format!("{} changed while it was read", path.display()));
    }
    Ok(json!({
        "size": length,
        "modified": modified_nanos(&metadata)?,
        "sha256": format!("{:x}", hash.finalize()),
    }))
}

/// The (kind, path) pairs of a record's `exports.touched`; None when it has none (a record of a
/// pass without pregame exporters) or it is not that shape.
fn recorded_touches(exports: &Value) -> Option<BTreeSet<(Touch, String)>> {
    let mut touched = BTreeSet::new();
    for entry in exports.get("touched")?.as_array()? {
        let touch = match entry.get(0)?.as_str()? {
            "path" => Touch::Path,
            "listing" => Touch::Listing,
            _ => return None,
        };
        touched.insert((touch, normalized(entry.get(1)?.as_str()?)?));
    }
    Some(touched)
}

/// 0.2.0-dev.32.1: the files a record's pass wrote (`exports.written`, sorted). Each must be a path
/// the pass used. A record from before has none: when its pass used no path of the export folder
/// there is nothing to name, otherwise the pass runs once and records them.
fn recorded_written(
    exports: &Value,
    touched: &BTreeSet<(Touch, String)>,
) -> Result<BTreeSet<String>, String> {
    let used = |name: &String| touched.contains(&(Touch::Path, name.clone()));
    let Some(list) = exports.get("written") else {
        return if touched.iter().any(|(touch, _)| *touch == Touch::Path) {
            Err("the record does not say which export files its pass wrote".into())
        } else {
            Ok(BTreeSet::new())
        };
    };
    list.as_array()
        .and_then(|list| {
            list.iter()
                .map(|entry| entry.as_str().and_then(normalized).filter(used))
                .collect::<Option<BTreeSet<_>>>()
        })
        .ok_or_else(|| "exports differs from the last pass".to_owned())
}

/// A path below the export folder from its `/`-joined parts.
fn below(dir: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// For each path the pass used, sorted: [kind, path, state now].
fn export_state(dir: &Path, touched: &BTreeSet<(Touch, String)>) -> Result<Vec<Value>, String> {
    touched
        .iter()
        .map(|(touch, relative)| {
            let path = below(dir, relative);
            Ok(match touch {
                Touch::Path => json!(["path", relative, path_state(&path)?]),
                Touch::Listing => json!(["listing", relative, listing_state(&path)?]),
            })
        })
        .collect()
}

/// A file's size and SHA-256 (no time: a runtime mod or the pass writing the same bytes again is no
/// change), `"folder"`, a link by what it leads to (`linked`), `"other"`, or null when nothing is
/// there.
fn path_state(path: &Path) -> Result<Value, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => linked(path, path_state),
        Ok(metadata) if metadata.is_file() => {
            let large = metadata.len() > WHOLE_EXPORT_HASH;
            let hashed = with_hash(path, large.then_some(EDGE))?;
            Ok(if large {
                hashed
            } else {
                json!({"size": hashed["size"], "sha256": hashed["sha256"]})
            })
        }
        Ok(metadata) if metadata.is_dir() => Ok(Value::from("folder")),
        Ok(_) => Ok(Value::from("other")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Kiln review: the export API follows links (`io.read_export_to_string` and `io.export_list`
/// resolve them), so a link is known by where it leads and the state of what is there; null where it
/// leads nowhere. The resolved path holds no link, so `state` does not come back here.
fn linked(path: &Path, state: fn(&Path) -> Result<Value, String>) -> Result<Value, String> {
    match fs::canonicalize(path) {
        Ok(target) => Ok(json!({"link": target.to_string_lossy(), "state": state(&target)?})),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({"link": null})),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The sorted names of a listed folder's entries, with their kind (a link with where it leads, as
/// `io.export_list` names it by that); null when it is not there, `"not a folder"` when something
/// else is, and a link to a folder by what it leads to (`linked`).
fn listing_state(path: &Path) -> Result<Value, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => return linked(path, listing_state),
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(Value::from("not a folder")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))? {
        let entry = entry.map_err(|error| format!("{}: {error}", path.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        names.push(match entry.file_type() {
            Ok(kind) if kind.is_symlink() => {
                let target = fs::canonicalize(entry.path())
                    .ok()
                    .map(|target| target.to_string_lossy().into_owned());
                json!([name, "link", target])
            }
            Ok(kind) if kind.is_dir() => json!([name, "folder"]),
            Ok(kind) if kind.is_file() => json!([name, "file"]),
            Ok(_) => json!([name, "other"]),
            Err(error) => return Err(format!("{}: {error}", entry.path().display())),
        });
        if names.len() > MAX_EXPORT_ENTRIES {
            return Err(format!(
                "{} has more than {MAX_EXPORT_ENTRIES} entries",
                path.display()
            ));
        }
    }
    names.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
    Ok(Value::from(names))
}

/// Steam's build id of the installation (`buildid` in `steamapps/appmanifest_<app>.acf`), or null
/// where Steam's manifest is not there (a server installed without Steam).
fn steam_build(root: &Path, file_name: &str) -> Value {
    let app = if file_name == "enshrouded_server" {
        "2278520"
    } else {
        "1203620"
    };
    let Some(steamapps) = root.parent().and_then(Path::parent) else {
        return Value::Null;
    };
    let Ok(text) = fs::read_to_string(steamapps.join(format!("appmanifest_{app}.acf"))) else {
        return Value::Null;
    };
    text.lines()
        .find_map(|line| {
            let mut parts = line.split('"').filter(|part| !part.trim().is_empty());
            (parts.next()?.eq_ignore_ascii_case("buildid"))
                .then(|| parts.next().map(str::to_owned))
                .flatten()
        })
        .map(Value::from)
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Game {
        _temp: TempDir,
        root: PathBuf,
        exports: PathBuf,
    }

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A game folder after a pass, with the export folder of a player's report (2026-11-25): pregame
    /// exporters wrote flat files at the export folder's top (XHL Area Harvest, Auto Loot Plus) and a
    /// folder of their own (Unified EML Tweaks: `unified-tweaks/`); runtime mods write beside them
    /// while the game runs (Unified Tweaks Live: `unified-tweaks-live/`, World Editor, a native DLL).
    fn game() -> Game {
        let base = std::env::temp_dir().join(format!("sf-prepared-{}", uuid::Uuid::new_v4()));
        let root = base.join("steamapps/common/Enshrouded");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            base.join("steamapps/appmanifest_1203620.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"1203620\"\n\t\"buildid\"\t\t\"26430625\"\n}\n",
        )
        .unwrap();
        fs::write(root.join("enshrouded.kfc"), b"patched header").unwrap();
        fs::write(
            root.join("enshrouded.kfc_resources"),
            vec![7u8; 3 * EDGE as usize],
        )
        .unwrap();
        fs::write(root.join("enshrouded.kfc.bak"), b"original header").unwrap();
        fs::write(
            root.join("enshrouded.kfc_resources.bak"),
            b"original resources",
        )
        .unwrap();
        let exports = root.join("shroudforge/exports");
        fs::create_dir_all(exports.join("unified-tweaks")).unwrap();
        fs::create_dir_all(exports.join("unified-tweaks-live")).unwrap();
        fs::write(
            exports.join("xhl-area-harvest-family-manifest.tsv"),
            b"family\trows",
        )
        .unwrap();
        fs::write(
            exports.join("auto-loot-plus-report.txt"),
            b"boss:field\tlabel",
        )
        .unwrap();
        fs::write(exports.join("unified-tweaks/ut-reference.txt"), b"UTREF 1").unwrap();
        fs::write(
            exports.join("unified-tweaks/user-settings.json"),
            b"{\"a\":1}",
        )
        .unwrap();
        fs::write(exports.join("unified-tweaks-live/level-limit.txt"), b"25").unwrap();
        Game {
            _temp: TempDir(base),
            root,
            exports,
        }
    }

    /// What the pregame exporters did in that pass: wrote three files, read one, looked for one that
    /// was not there, listed their own folder.
    fn pass_touches() -> ExportTouches {
        let touches = ExportTouches::default();
        touches.path("xhl-area-harvest-family-manifest.tsv");
        touches.path("auto-loot-plus-report.txt");
        touches.path("unified-tweaks/ut-reference.txt");
        touches.path("unified-tweaks/user-settings.json");
        touches.path("unified-tweaks/settings-last-launch.json");
        touches.listing("unified-tweaks");
        touches
    }

    fn inputs<'a>(fingerprint: &'a str, exporters: Option<&'a Path>) -> PassInputs<'a> {
        PassInputs {
            fingerprint,
            exports_enabled: true,
            exporters,
        }
    }

    fn none() -> ExportTouches {
        ExportTouches::default()
    }

    /// Rewrites a file with the same length and puts its last-write time back: only the hash can
    /// tell.
    fn rewrite_keeping_time(path: &Path, bytes: &[u8]) {
        let time = fs::metadata(path).unwrap().modified().unwrap();
        fs::write(path, bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn later(path: &Path) {
        let time =
            fs::metadata(path).unwrap().modified().unwrap() + std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    /// What runtime mods write into the export folder while the game runs, none of it through the
    /// pregame pass: new flat files at the top, files in their own folders (new and existing), a
    /// native DLL's folder, World Editor's state, diagnostics.
    fn play_a_session(g: &Game, session: u32) {
        let e = &g.exports;
        fs::write(
            e.join("unified-tweaks-live/level-limit.txt"),
            format!("{}", 25 + session),
        )
        .unwrap();
        fs::write(
            e.join("unified-tweaks-live/enemy-scale.txt"),
            format!("scale {session}"),
        )
        .unwrap();
        fs::create_dir_all(e.join("weapon_holster")).unwrap();
        fs::write(
            e.join("weapon_holster/start.txt"),
            format!("start {session}"),
        )
        .unwrap();
        fs::create_dir_all(e.join("world-editor/blueprints")).unwrap();
        fs::write(
            e.join("world-editor/editor-state.txt"),
            format!("state {session}"),
        )
        .unwrap();
        fs::write(e.join(format!("runtime-counter-{session}.txt")), b"x").unwrap();
        fs::create_dir_all(e.join("diagnostics")).unwrap();
        fs::write(e.join("diagnostics/capture.runtime"), format!("{session}")).unwrap();
    }

    #[test]
    fn an_unchanged_game_folder_matches_the_record() {
        let g = game();
        let exports = g.exports.clone();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Ok(())
        );
        let recorded: Value =
            serde_json::from_slice(&fs::read(record_path(&g.root, "enshrouded")).unwrap()).unwrap();
        assert_eq!(recorded["build"], "26430625");
        assert_eq!(recorded["scheme"], SCHEME);
    }

    #[test]
    fn no_record_or_a_forgotten_record_means_apply() {
        let g = game();
        assert!(current(&g.root, "enshrouded", &inputs("f1", None)).is_err());
        record(&g.root, "enshrouded", &inputs("f1", None), &none()).unwrap();
        forget(&g.root, "enshrouded").unwrap();
        assert!(current(&g.root, "enshrouded", &inputs("f1", None)).is_err());
        forget(&g.root, "enshrouded").unwrap();
    }

    /// The player's case: runtime mods' writes into the export folder are no reason for a pass.
    #[test]
    fn runtime_writes_under_exports_by_other_mods_do_not_count() {
        let g = game();
        let exports = g.exports.clone();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        play_a_session(&g, 1);
        // a runtime mod's folder that was there at the pass, its file touched again
        later(&g.exports.join("unified-tweaks-live/level-limit.txt"));
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Ok(()),
            "runtime writes outside what the pregame pass used"
        );
    }

    /// Each start checks the record and, when it holds, leaves it as it is; sessions in between write
    /// into the export folder. Three starts, one pass.
    #[test]
    fn the_record_stays_current_across_starts_with_sessions_between() {
        let g = game();
        let exports = g.exports.clone();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        let written = fs::read(record_path(&g.root, "enshrouded")).unwrap();
        for session in 1..=3 {
            play_a_session(&g, session);
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(()),
                "start {} after session {session}",
                session + 1
            );
            assert!(
                fs::read(record_path(&g.root, "enshrouded")).unwrap() == written,
                "a check never rewrites the record"
            );
        }
    }

    /// What the pregame exporters wrote, read or looked for, changed or deleted, means a pass.
    #[test]
    fn an_exporters_own_output_changed_or_deleted_counts() {
        type Change = fn(&Game);
        let changes: [(&str, Change); 9] = [
            ("a flat output rewritten", |g| {
                fs::write(
                    g.exports.join("xhl-area-harvest-family-manifest.tsv"),
                    b"other rows",
                )
                .unwrap()
            }),
            ("a flat output deleted", |g| {
                fs::remove_file(g.exports.join("auto-loot-plus-report.txt")).unwrap()
            }),
            ("an output rewritten with the same length and time", |g| {
                rewrite_keeping_time(
                    &g.exports.join("unified-tweaks/ut-reference.txt"),
                    b"UTREF 2",
                )
            }),
            ("an output in the exporter's folder deleted", |g| {
                fs::remove_file(g.exports.join("unified-tweaks/ut-reference.txt")).unwrap()
            }),
            ("a file the pass read changed", |g| {
                fs::write(
                    g.exports.join("unified-tweaks/user-settings.json"),
                    b"{\"a\":2}",
                )
                .unwrap()
            }),
            (
                "a file the pass looked for and did not find appeared",
                |g| {
                    fs::write(
                        g.exports.join("unified-tweaks/settings-last-launch.json"),
                        b"{}",
                    )
                    .unwrap()
                },
            ),
            ("a file added to a folder the pass listed", |g| {
                fs::write(g.exports.join("unified-tweaks/new.txt"), b"x").unwrap()
            }),
            ("an output replaced by a folder", |g| {
                fs::remove_file(g.exports.join("auto-loot-plus-report.txt")).unwrap();
                fs::create_dir(g.exports.join("auto-loot-plus-report.txt")).unwrap()
            }),
            ("the whole export folder deleted", |g| {
                fs::remove_dir_all(&g.exports).unwrap()
            }),
        ];
        for (what, change) in changes {
            let g = game();
            let exports = g.exports.clone();
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &pass_touches(),
            )
            .unwrap();
            play_a_session(&g, 1);
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(())
            );
            change(&g);
            let result = current(&g.root, "enshrouded", &inputs("f1", Some(&exports)));
            assert_eq!(
                result,
                Err("exports differs from the last pass".to_owned()),
                "{what}: must apply again"
            );
        }
    }

    #[test]
    fn any_change_means_apply() {
        type Change = fn(&Game);
        let changes: [(&str, Change); 9] = [
            ("kfc rewritten, same length and time", |g| {
                rewrite_keeping_time(&g.root.join("enshrouded.kfc"), b"vanilla header")
            }),
            ("kfc touched", |g| later(&g.root.join("enshrouded.kfc"))),
            ("kfc removed", |g| {
                fs::remove_file(g.root.join("enshrouded.kfc")).unwrap()
            }),
            ("resources start rewritten", |g| {
                let path = g.root.join("enshrouded.kfc_resources");
                let mut bytes = fs::read(&path).unwrap();
                bytes[0] = 8;
                rewrite_keeping_time(&path, &bytes)
            }),
            ("resources replaced", |g| {
                fs::write(g.root.join("enshrouded.kfc_resources"), b"vanilla").unwrap()
            }),
            ("backup replaced", |g| {
                fs::write(g.root.join("enshrouded.kfc.bak"), b"a newer original").unwrap()
            }),
            ("resource backup moved aside", |g| {
                fs::remove_file(g.root.join("enshrouded.kfc_resources.bak")).unwrap()
            }),
            ("game build", |g| {
                let manifest = g.root.join("../../appmanifest_1203620.acf");
                let text = fs::read_to_string(&manifest)
                    .unwrap()
                    .replace("26430625", "26500000");
                fs::write(manifest, text).unwrap()
            }),
            ("record of another scheme", |g| {
                let path = record_path(&g.root, "enshrouded");
                let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                value["scheme"] = json!("kiln-sf-prepared 0");
                fs::write(path, value.to_string()).unwrap()
            }),
        ];
        for (what, change) in changes {
            let g = game();
            let exports = g.exports.clone();
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &pass_touches(),
            )
            .unwrap();
            change(&g);
            assert!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err(),
                "{what}: must apply again"
            );
        }
    }

    /// Stale game data (HadToRegister, 2026-11-26): a record of scheme 2, as 0.2.0-dev.31.12 to 31.15 left it, was
    /// written by a pass that restored its clean copy without asking Steam's manifest whether the copy is the game's
    /// own. A start never skips its pass on such a record (the pass's check of the clean copy runs once), and the
    /// record still proves that the live header is that pass's output.
    #[test]
    fn a_record_from_before_the_clean_copy_was_proven_means_one_pass() {
        let g = game();
        let exports = g.exports.clone();
        record(&g.root, "enshrouded", &inputs("f1", Some(&exports)), &pass_touches()).unwrap();
        let path = record_path(&g.root, "enshrouded");
        let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["scheme"] = json!("kiln-sf-prepared 2");
        fs::write(&path, old.to_string()).unwrap();
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Err("the record is of another scheme".to_owned())
        );
        assert!(left_live_header(&g.root, "enshrouded"));
    }

    /// A record of scheme 1 (it listed the whole export folder) as 0.2.0-dev.31.10 left it: the first
    /// start of this runtime applies once, records scheme 2, and the starts after it reuse that pass
    /// while runtime mods write into the export folder.
    #[test]
    fn an_older_scheme_means_one_pass_then_reuse() {
        let g = game();
        let exports = g.exports.clone();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        let path = record_path(&g.root, "enshrouded");
        let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["scheme"] = json!("kiln-sf-prepared 1");
        old["exports"] = json!([["auto-loot-plus-report.txt", "file", 16, "1"]]);
        fs::write(&path, old.to_string()).unwrap();
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Err("the record is of another scheme".to_owned())
        );
        // the scheme 1 record still proves that the live header is the last pass's output
        assert!(left_live_header(&g.root, "enshrouded"));
        // the pass runs and records
        forget(&g.root, "enshrouded").unwrap();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        for session in 1..=2 {
            play_a_session(&g, session);
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(())
            );
        }
    }

    #[test]
    fn other_pass_inputs_mean_apply() {
        let g = game();
        let exports = g.exports.clone();
        record(&g.root, "enshrouded", &inputs("f1", None), &none()).unwrap();
        assert_eq!(current(&g.root, "enshrouded", &inputs("f1", None)), Ok(()));
        // another package plan or package file
        assert!(current(&g.root, "enshrouded", &inputs("f2", None)).is_err());
        // a pregame exporter now (the record has no export state)
        assert!(current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err());
        // exports switched off
        let off = PassInputs {
            fingerprint: "f1",
            exports_enabled: false,
            exporters: None,
        };
        assert!(current(&g.root, "enshrouded", &off).is_err());
        // the server's record is its own
        assert!(current(&g.root, "enshrouded_server", &inputs("f1", None)).is_err());
        // no pregame exporter any more (the record has an export state)
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &pass_touches(),
        )
        .unwrap();
        assert!(current(&g.root, "enshrouded", &inputs("f1", None)).is_err());
    }

    #[test]
    fn exports_outside_a_pregame_exporter_pass_do_not_count() {
        let g = game();
        record(&g.root, "enshrouded", &inputs("f1", None), &none()).unwrap();
        fs::write(g.exports.join("world-editor-capture.sfbp"), b"x").unwrap();
        assert_eq!(current(&g.root, "enshrouded", &inputs("f1", None)), Ok(()));
    }

    /// An exporter that used nothing in the export folder records an empty state, which holds.
    #[test]
    fn an_exporter_pass_that_used_no_export_is_current() {
        let g = game();
        let exports = g.exports.clone();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &none(),
        )
        .unwrap();
        play_a_session(&g, 1);
        fs::remove_file(g.exports.join("auto-loot-plus-report.txt")).unwrap();
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Ok(())
        );
    }

    #[test]
    fn touches_keep_relative_paths_inside_the_export_folder() {
        let touches = ExportTouches::default();
        touches.path("./a\\b//c.txt");
        touches.path("../outside.txt");
        touches.path("C:/outside.txt");
        touches.listing("");
        assert_eq!(
            touches.touched().into_iter().collect::<Vec<_>>(),
            vec![
                (Touch::Path, "a/b/c.txt".to_owned()),
                (Touch::Listing, String::new())
            ]
        );
    }

    /// Kiln review (0.2.0-dev.31.12): a path the record cannot name (a part with `:`, such as an NTFS
    /// stream `file:stream`, which ShroudForge's own path check lets through) leaves no record, so the
    /// next start runs the pass: what the pass used is never left out of the record.
    #[test]
    fn a_path_the_record_cannot_name_leaves_no_record() {
        let g = game();
        let exports = g.exports.clone();
        let touches = pass_touches();
        touches.path("unified-tweaks/ut-reference.txt:stream");
        assert!(
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &touches
            )
            .is_err(),
            "a pass that used a path the record cannot name is not recorded"
        );
        assert!(current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err());
        // a copy of the note shares it
        let copy = touches.clone();
        let fresh = ExportTouches::default();
        fresh.path("a.txt");
        assert!(record(&g.root, "enshrouded", &inputs("f1", Some(&exports)), &copy).is_err());
        assert!(record(&g.root, "enshrouded", &inputs("f1", Some(&exports)), &fresh).is_ok());
    }

    /// Kiln review (0.2.0-dev.31.12): the export API follows links (`io.read_export_to_string` and
    /// `io.export_list` resolve them), so a link the pass used is known by what it leads to: a file
    /// read through a link, a folder listed through a link, a listed folder's entry that is a link.
    #[cfg(unix)]
    #[test]
    fn a_link_the_pass_used_is_known_by_what_it_leads_to() {
        use std::os::unix::fs::symlink;
        type Change = fn(&Game);
        let changes: [(&str, Change); 4] = [
            ("the file a link the pass read leads to changed", |g| {
                fs::write(
                    g.exports.join("unified-tweaks/user-settings.json"),
                    b"{\"a\":2}",
                )
                .unwrap()
            }),
            ("a file added to the folder a listed link leads to", |g| {
                fs::write(g.exports.join("unified-tweaks/new.txt"), b"x").unwrap()
            }),
            ("an entry of a listed folder links elsewhere", |g| {
                fs::remove_file(g.exports.join("linked/alias")).unwrap();
                symlink(
                    "../xhl-area-harvest-family-manifest.tsv",
                    g.exports.join("linked/alias"),
                )
                .unwrap()
            }),
            ("the link the pass read leads nowhere", |g| {
                fs::remove_file(g.exports.join("unified-tweaks/user-settings.json")).unwrap()
            }),
        ];
        for (what, change) in changes {
            let g = game();
            let exports = g.exports.clone();
            symlink(
                "unified-tweaks/user-settings.json",
                exports.join("settings-link.json"),
            )
            .unwrap();
            symlink("unified-tweaks", exports.join("tweaks-link")).unwrap();
            fs::create_dir_all(exports.join("linked")).unwrap();
            symlink("../auto-loot-plus-report.txt", exports.join("linked/alias")).unwrap();
            let touches = ExportTouches::default();
            touches.path("settings-link.json");
            touches.listing("tweaks-link");
            touches.listing("linked");
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &touches,
            )
            .unwrap();
            play_a_session(&g, 1);
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(()),
                "{what}: unchanged links hold"
            );
            change(&g);
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Err("exports differs from the last pass".to_owned()),
                "{what}: must apply again"
            );
        }
    }

    /// Kiln review (0.2.0-dev.31.12): an export folder that is a link (moved to another drive) and that
    /// the pass listed: a file added at its top runs the pass.
    #[cfg(unix)]
    #[test]
    fn a_linked_export_folder_that_the_pass_listed() {
        let g = game();
        let moved = g.root.join("../exports-elsewhere");
        fs::rename(&g.exports, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &g.exports).unwrap();
        let exports = g.exports.clone();
        let touches = ExportTouches::default();
        touches.listing("");
        touches.path("");
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &touches,
        )
        .unwrap();
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Ok(())
        );
        fs::write(moved.join("new-at-the-top.txt"), b"x").unwrap();
        assert!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err(),
            "a file added to the listed export folder"
        );
    }

    /// An export file over 16 MiB is known by its size, time and the SHA-256 of its first and last
    /// MiB: a change at either end or a new time runs the pass.
    #[test]
    fn a_large_export_is_known_by_its_size_time_and_ends() {
        type Change = fn(&Path);
        let changes: [(&str, Change); 3] = [
            ("its first byte, same time", |path| {
                let mut bytes = fs::read(path).unwrap();
                bytes[0] = 2;
                rewrite_keeping_time(path, &bytes)
            }),
            ("its last byte, same time", |path| {
                let mut bytes = fs::read(path).unwrap();
                *bytes.last_mut().unwrap() = 2;
                rewrite_keeping_time(path, &bytes)
            }),
            ("a new time", |path| later(path)),
        ];
        for (what, change) in changes {
            let g = game();
            let exports = g.exports.clone();
            let big = exports.join("unified-tweaks/big.bin");
            fs::write(&big, vec![1u8; (WHOLE_EXPORT_HASH + 1) as usize]).unwrap();
            let touches = pass_touches();
            touches.path("unified-tweaks/big.bin");
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &touches,
            )
            .unwrap();
            let recorded: Value =
                serde_json::from_slice(&fs::read(record_path(&g.root, "enshrouded")).unwrap())
                    .unwrap();
            let state = recorded["exports"]["touched"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry[1] == "unified-tweaks/big.bin")
                .unwrap()[2]
                .clone();
            assert!(state["modified"].is_string(), "{state}");
            assert_eq!(state["size"], WHOLE_EXPORT_HASH + 1);
            change(&big);
            assert!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err(),
                "{what}: must apply again"
            );
        }
    }

    /// Unified EML Tweaks' pass: what it wrote (its outputs, its settings copy, which it also read),
    /// what it only read, and what it looked for and did not find.
    fn tweaks_pass() -> ExportTouches {
        let touches = pass_touches();
        touches.path("unified-tweaks/pickaxe-fade.txt");
        touches.path("unified-tweaks/loot-sync.txt");
        for written in [
            "xhl-area-harvest-family-manifest.tsv",
            "auto-loot-plus-report.txt",
            "unified-tweaks/ut-reference.txt",
            "unified-tweaks/user-settings.json",
            "unified-tweaks/pickaxe-fade.txt",
        ] {
            touches.wrote(written);
        }
        touches
    }

    const TWEAKS_WROTE: [&str; 5] = [
        "auto-loot-plus-report.txt",
        "unified-tweaks/pickaxe-fade.txt",
        "unified-tweaks/user-settings.json",
        "unified-tweaks/ut-reference.txt",
        "xhl-area-harvest-family-manifest.tsv",
    ];

    fn modified(path: &Path) -> std::time::SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    /// Every file of the export folder as an earlier start left it: an hour older.
    fn an_hour_older(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                an_hour_older(&path);
            } else {
                let time = modified(&path) - std::time::Duration::from_secs(3600);
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(time)
                    .unwrap();
            }
        }
    }

    /// 0.2.0-dev.32.1 (fix-eml-reuse decision 1): Unified EML Tweaks' `ut_native.dll` trusts
    /// `pickaxe-fade.txt` and `user-settings.json` only when their last-write time is not older than
    /// the game process (GetFileAttributesExA's ftLastWriteTime against GetProcessTimes' creation time,
    /// CompareFileTime), so on a start that reused the pass its pickaxe fade and its settings copy
    /// were "from an earlier launch". A reused pass now leaves what it wrote as a pass of this start
    /// would: those files get this start's time; what it only read or looked for, and runtime mods'
    /// files, keep theirs; nothing's content changes; the record of small files stays as it is.
    #[test]
    fn a_reused_pass_gives_the_files_it_wrote_this_starts_time() {
        let g = game();
        let exports = g.exports.clone();
        fs::write(exports.join("unified-tweaks/pickaxe-fade.txt"), b"active 1").unwrap();
        fs::write(exports.join("unified-tweaks/loot-sync.txt"), b"L 1 250 4").unwrap();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &tweaks_pass(),
        )
        .unwrap();
        let recorded: Value =
            serde_json::from_slice(&fs::read(record_path(&g.root, "enshrouded")).unwrap()).unwrap();
        assert_eq!(
            recorded["exports"]["written"],
            json!(TWEAKS_WROTE),
            "{recorded}"
        );
        let written = fs::read(record_path(&g.root, "enshrouded")).unwrap();
        for start in 1..=2 {
            play_a_session(&g, start);
            an_hour_older(&exports);
            let read_only = modified(&exports.join("unified-tweaks/loot-sync.txt"));
            let runtime = modified(&exports.join("unified-tweaks-live/level-limit.txt"));
            let contents: Vec<Vec<u8>> = TWEAKS_WROTE
                .iter()
                .map(|file| fs::read(exports.join(file)).unwrap())
                .collect();
            // the game process of this start
            let launch = std::time::SystemTime::now();
            assert_eq!(
                reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(TWEAKS_WROTE.iter().map(|file| file.to_string()).collect()),
                "start {start}"
            );
            for file in TWEAKS_WROTE {
                assert!(
                    modified(&exports.join(file)) >= launch,
                    "start {start}: {file} is written in this start"
                );
            }
            assert_eq!(
                modified(&exports.join("unified-tweaks/loot-sync.txt")),
                read_only,
                "a file the pass only read keeps its time"
            );
            assert_eq!(
                modified(&exports.join("unified-tweaks-live/level-limit.txt")),
                runtime,
                "a runtime mod's file keeps its time"
            );
            assert!(
                !exports
                    .join("unified-tweaks/settings-last-launch.json")
                    .exists()
            );
            for (file, bytes) in TWEAKS_WROTE.iter().zip(&contents) {
                assert_eq!(&fs::read(exports.join(file)).unwrap(), bytes, "{file}");
            }
            assert!(
                fs::read(record_path(&g.root, "enshrouded")).unwrap() == written,
                "the record of small files stays as it is"
            );
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(())
            );
        }
    }

    /// The record is checked before any time changes: an output that changed means a pass, and no
    /// file the last pass wrote looks written in this start.
    #[test]
    fn a_reuse_checks_the_contents_before_it_gives_a_time() {
        let g = game();
        let exports = g.exports.clone();
        fs::write(exports.join("unified-tweaks/pickaxe-fade.txt"), b"active 1").unwrap();
        fs::write(exports.join("unified-tweaks/loot-sync.txt"), b"L 1 250 4").unwrap();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &tweaks_pass(),
        )
        .unwrap();
        an_hour_older(&exports);
        rewrite_keeping_time(
            &exports.join("unified-tweaks/pickaxe-fade.txt"),
            b"active 2",
        );
        let before: Vec<_> = TWEAKS_WROTE
            .iter()
            .map(|file| modified(&exports.join(file)))
            .collect();
        assert_eq!(
            reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Err("exports differs from the last pass".to_owned())
        );
        let after: Vec<_> = TWEAKS_WROTE
            .iter()
            .map(|file| modified(&exports.join(file)))
            .collect();
        assert_eq!(before, after);
    }

    /// What `io.export_copy`, `io.export_rename` and `io.export_delete` do to a file's last-write time:
    /// a copy has its source's (Windows' CopyFile keeps it), a renamed file keeps its own, a deleted
    /// file is gone. So a copy of a file the pass wrote is written in this start, a copy of an older
    /// file is not.
    #[test]
    fn copies_renames_and_deletes_carry_whether_the_pass_wrote_a_file() {
        let touches = ExportTouches::default();
        touches.wrote("scratch/a.txt");
        touches.copied("scratch/a.txt", "scratch/b.txt");
        touches.copied("older.txt", "scratch/copy-of-older.txt");
        touches.renamed("scratch/b.txt", "scratch/c.txt");
        touches.wrote("scratch/e.txt");
        touches.deleted("scratch/e.txt");
        // an older file takes the deleted one's name: it keeps its own time
        touches.wrote("scratch/d.txt");
        touches.deleted("scratch/d.txt");
        touches.renamed("older-too.txt", "scratch/d.txt");
        touches.wrote(".\\scratch//f.txt");
        assert_eq!(
            touches.written().into_iter().collect::<Vec<_>>(),
            ["scratch/a.txt", "scratch/c.txt", "scratch/f.txt"]
        );
        // a name the record cannot hold
        touches.wrote("../outside.txt");
        let g = game();
        let exports = g.exports.clone();
        assert!(
            record(
                &g.root,
                "enshrouded",
                &inputs("f1", Some(&exports)),
                &touches
            )
            .is_err()
        );
    }

    /// A record from before 0.2.0-dev.32.1 does not say which files its pass wrote: when its pass used
    /// a path of the export folder, the start runs the pass once (it then records them); when it used
    /// none, there is nothing to give a time and the record holds. A file in the list that the pass
    /// did not use is a record that cannot be trusted.
    #[test]
    fn a_record_without_the_files_its_pass_wrote() {
        let g = game();
        let exports = g.exports.clone();
        let path = record_path(&g.root, "enshrouded");
        let strip = |change: fn(&mut Value)| {
            let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            change(&mut value);
            fs::write(&path, value.to_string()).unwrap();
        };
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &tweaks_pass(),
        )
        .unwrap();
        strip(|value| {
            value["exports"].as_object_mut().unwrap().remove("written");
        });
        assert_eq!(
            current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Err("the record does not say which export files its pass wrote".to_owned())
        );
        assert!(reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err());

        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &tweaks_pass(),
        )
        .unwrap();
        strip(|value| value["exports"]["written"] = json!(["unified-tweaks-live/level-limit.txt"]));
        assert!(current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err());

        let listed = ExportTouches::default();
        listed.listing("unified-tweaks");
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &listed,
        )
        .unwrap();
        strip(|value| {
            value["exports"].as_object_mut().unwrap().remove("written");
        });
        assert_eq!(
            reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
            Ok(Vec::new())
        );
    }

    /// A file over 16 MiB is known by its time too: after a reused pass gives it this start's time,
    /// the record takes that time, so the next start reuses the pass again.
    #[test]
    fn a_large_file_the_pass_wrote_takes_the_time_in_the_record_too() {
        let g = game();
        let exports = g.exports.clone();
        let big = exports.join("unified-tweaks/big.bin");
        fs::write(&big, vec![1u8; (WHOLE_EXPORT_HASH + 1) as usize]).unwrap();
        // the pass of an earlier start
        an_hour_older(&exports);
        let touches = pass_touches();
        touches.path("unified-tweaks/big.bin");
        touches.wrote("unified-tweaks/big.bin");
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &touches,
        )
        .unwrap();
        for start in 1..=3 {
            let launch = std::time::SystemTime::now();
            assert_eq!(
                reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(vec!["unified-tweaks/big.bin".to_owned()]),
                "start {start}"
            );
            assert!(modified(&big) >= launch, "start {start}");
            assert_eq!(
                current(&g.root, "enshrouded", &inputs("f1", Some(&exports))),
                Ok(()),
                "start {start}: the record holds after the reuse"
            );
        }
        // anything else that gives it a new time still means a pass
        later(&big);
        assert!(current(&g.root, "enshrouded", &inputs("f1", Some(&exports))).is_err());
    }

    /// A file the pass wrote that is read-only now (a player who keeps a settings file from being
    /// changed, a copy restored from a backup) still takes this start's time: only its time changes,
    /// which a read-only file allows (Windows: FILE_WRITE_ATTRIBUTES, as clearing the attribute
    /// itself needs). Running the pass instead would fail to write it, and its package with it, on
    /// every start, where reusing the pass keeps the package's output. Content and mode stay.
    #[cfg(unix)]
    #[test]
    fn a_read_only_file_the_pass_wrote_still_takes_the_time() {
        use std::os::unix::fs::PermissionsExt;
        let g = game();
        let exports = g.exports.clone();
        fs::write(exports.join("unified-tweaks/pickaxe-fade.txt"), b"active 1").unwrap();
        fs::write(exports.join("unified-tweaks/loot-sync.txt"), b"L 1 250 4").unwrap();
        record(
            &g.root,
            "enshrouded",
            &inputs("f1", Some(&exports)),
            &tweaks_pass(),
        )
        .unwrap();
        an_hour_older(&exports);
        let fade = exports.join("unified-tweaks/pickaxe-fade.txt");
        fs::set_permissions(&fade, fs::Permissions::from_mode(0o444)).unwrap();
        let launch = std::time::SystemTime::now();
        let result = reuse(&g.root, "enshrouded", &inputs("f1", Some(&exports)));
        let mode = fs::metadata(&fade).unwrap().permissions().mode() & 0o777;
        let time = modified(&fade);
        fs::set_permissions(&fade, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            result,
            Ok(TWEAKS_WROTE.iter().map(|file| file.to_string()).collect()),
        );
        assert!(time >= launch, "the read-only file is written in this start");
        assert_eq!(mode, 0o444, "it stays read-only");
        assert_eq!(fs::read(&fade).unwrap(), b"active 1");
    }

    #[test]
    fn a_missing_steam_manifest_is_no_build_on_both_sides() {
        let g = game();
        fs::remove_file(g.root.join("../../appmanifest_1203620.acf")).unwrap();
        record(&g.root, "enshrouded", &inputs("f1", None), &none()).unwrap();
        assert_eq!(current(&g.root, "enshrouded", &inputs("f1", None)), Ok(()));
    }
}
