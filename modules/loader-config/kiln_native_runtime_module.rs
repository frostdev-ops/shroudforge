//! Kiln layer (frostdev-ops/shroudforge, Kiln 0.2.0-dev.33.18): the module of this process that holds ShroudForge's
//! native runtime, the `KfcRuntime*` exports of `modules/game-runtime/native/abi/runtime_api.h`.
//!
//! Since upstream 1.8.5 ShroudForge links its Rust runtime and its native runtime into one entry DLL, `dbghelp.dll`,
//! and its Rust code finds the native runtime with `GetModuleHandleW("dbghelp.dll")` (the game-runtime bridge, the
//! building input, the Steam transport and the runtime health snapshot). Kiln ships the two as separate DLLs from its
//! own folder (`shroudforge-runtime.dll` and `kfc-runtime.dll`, loaded by full path; `kiln/build.sh`), and in a game
//! that runs Kiln the process's `dbghelp.dll` is Windows' own: that lookup finds no `KfcRuntimeAbi`, so every live game
//! call of a ShroudForge mod would answer `missing-export:KfcRuntimeAbi` for the rest of the session.
//!
//! [`module`] answers the module that holds the native runtime:
//! - the module this code is linked into, when it exports `KfcRuntimeAbi` (upstream's `dbghelp.dll`: unchanged);
//! - otherwise `kfc-runtime.dll`, when it is loaded and exports `KfcRuntimeAbi` (Kiln's build).
//!
//! A module only counts when it exports `KfcRuntimeAbi`, so Windows' own `dbghelp.dll` is never taken. `None` means
//! no native runtime is loaded yet; callers treat that as upstream treats a missing `dbghelp.dll`.

#[cfg(windows)]
mod windows {
    use std::ffi::{c_char, c_void};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    }

    const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x2;
    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;

    /// Any address inside this module's image: `GetModuleHandleExW` answers the module that holds it.
    static ANCHOR: u8 = 0;

    fn holds_native_runtime(module: *mut c_void) -> bool {
        !module.is_null() && unsafe { !GetProcAddress(module, c"KfcRuntimeAbi".as_ptr()).is_null() }
    }

    pub fn module() -> Option<*mut c_void> {
        let mut own = std::ptr::null_mut();
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                (&raw const ANCHOR).cast(),
                &mut own,
            )
        } != 0;
        if found && holds_native_runtime(own) {
            return Some(own);
        }
        let name: Vec<u16> = "kfc-runtime.dll\0".encode_utf16().collect();
        let kiln = unsafe { GetModuleHandleW(name.as_ptr()) };
        holds_native_runtime(kiln).then_some(kiln)
    }
}

/// The module that holds the native runtime's exports (see the module documentation), or `None` while none is loaded.
#[cfg(windows)]
pub fn module() -> Option<*mut std::ffi::c_void> {
    windows::module()
}

// Wine or Windows: `cargo xwin test -p shroudforge-loader-config --lib kiln_native_runtime --target x86_64-pc-windows-msvc`.
// KILN_SF_TEST_KFC_RUNTIME names a built kfc-runtime.dll (kiln/build.sh); without it only the first half runs.
#[cfg(all(test, windows))]
mod kiln_native_runtime_tests {
    use super::module;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut std::ffi::c_void;
    }

    fn load(name: &std::ffi::OsStr) -> *mut std::ffi::c_void {
        let wide: Vec<u16> = name.encode_wide().chain(Some(0)).collect();
        unsafe { LoadLibraryW(wide.as_ptr()) }
    }

    #[test]
    fn windows_own_dbghelp_is_never_the_native_runtime_and_kilns_kfc_runtime_is() {
        // The test exe exports no KfcRuntimeAbi, and neither does the system's dbghelp.dll (a game that runs Kiln).
        assert!(!load("dbghelp.dll".as_ref()).is_null(), "the system's dbghelp.dll did not load");
        assert_eq!(module(), None);
        let Some(path) = std::env::var_os("KILN_SF_TEST_KFC_RUNTIME") else {
            eprintln!("KILN_SF_TEST_KFC_RUNTIME is not set: Kiln's kfc-runtime.dll half not run");
            return;
        };
        let kfc = load(&path);
        assert!(!kfc.is_null(), "{path:?} did not load");
        assert_eq!(module(), Some(kfc));
    }
}
