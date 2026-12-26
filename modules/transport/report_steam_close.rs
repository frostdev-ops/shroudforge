//! Kiln fork: whether the game's shutdown of Steam ends ShroudForge's Steam calls (`native/steam_close.h`).

/// `KfcRuntimeNetworkSteamClose`: 1 watched, 2 the game has closed Steam, 0 its shutdown of Steam was not found.
/// `None` without a native runtime, which is without any Steam call.
#[cfg(windows)]
fn state() -> Option<i32> {
    crate::symbol(b"KfcRuntimeNetworkStatus\0")?;
    let Some(address) = crate::symbol(b"KfcRuntimeNetworkSteamClose\0") else {
        return Some(0);
    };
    let state: unsafe extern "C" fn() -> i32 = unsafe { std::mem::transmute(address) };
    Some(unsafe { state() })
}

#[cfg(not(windows))]
fn state() -> Option<i32> {
    None
}

pub(crate) fn steam_is_closed() -> bool {
    state() == Some(2)
}

/// One line in the log, when the runtime starts.
pub fn report_steam_close() {
    match state() {
        Some(0) => tracing::warn!(
            target: "shroudforge::network",
            "This game build's shutdown of Steam was not found: a Steam call of ShroudForge during the game's stop can end the process with code 1"
        ),
        Some(_) => tracing::info!(
            target: "shroudforge::network",
            "The game's shutdown of Steam is watched: ShroudForge makes no Steam call once it begins"
        ),
        None => {}
    }
}
