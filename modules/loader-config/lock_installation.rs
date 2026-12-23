use fs2::FileExt;
use std::{fs, io::ErrorKind, path::Path};

fn open_lock_file(root: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(crate::paths::config_dir(root)).map_err(|error| error.to_string())?;
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(crate::paths::config_dir(root).join(".shroudforge-write.lock"))
        .map_err(|error| error.to_string())
}

pub fn installation_lock(root: &Path) -> Result<fs::File, String> {
    let lock = open_lock_file(root)?;
    lock.lock_exclusive().map_err(|error| error.to_string())?;
    Ok(lock)
}

/// Kiln layer: non-blocking form of [`installation_lock`]; returns `Ok(None)` when another process holds the lock.
pub fn try_installation_lock(root: &Path) -> Result<Option<fs::File>, String> {
    let lock = open_lock_file(root)?;
    match lock.try_lock_exclusive() {
        Ok(()) => Ok(Some(lock)),
        Err(error)
            if error.kind() == ErrorKind::WouldBlock
                || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
        {
            Ok(None)
        }
        Err(error) => Err(error.to_string()),
    }
}
