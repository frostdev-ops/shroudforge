//! Kiln layer (0.2.0-dev.33.18, KR-4HAR): crash isolation for a mod's native functions called from its Lua code.
//!
//! A fault inside a mod's DLL (an access violation, a C++ exception thrown out of the C ABI, ...) used to unwind through
//! the Lua runtime into the host's guard around `shroudforge_update`: every Lua mod stopped, and ShroudForge's log had no
//! line about it. Now the call ends with an error that names the function, the exception and the DLL with its offset
//! (`kiln_guarded_call.c` catches it on Windows), and that mod's native functions are off for the rest of the session:
//! its state after a fault is unknown, so it is not called again. `shroudforge.native.call` returns nil and that error,
//! as for any native call that failed; the mod's Lua code runs on, its later native calls return the same error, and
//! `shroudforge.native.functions()` lists none. The other mods run on.
//!
//! The guard takes only an exception raised in the mod's own code (its DLL, or what that called outside ShroudForge). A
//! fault in ShroudForge's own code (a host function the DLL called, such as log, push or the camera read), a stack
//! overflow, a corrupt heap and a fail-fast go on to the host's guard as before: the update stops, and the host names
//! the fault (`kiln_guarded_call.c` says why).
//!
//! This does not limit what a mod's native code may do. It only keeps one mod's crash from stopping the others.
use super::{NativeFunction, NativeResults, NativeValue};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

/// What the guard's filter copied from the exception record (`SfKilnNativeFault` in kiln_guarded_call.c).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct NativeFault {
    pub code: u32,
    pub params: u32,
    pub address: u64,
    pub info: [u64; 2],
}

#[cfg(windows)]
unsafe extern "C" {
    /// 1: the guard takes an exception with this code when the mod's own code raised it (`kiln_guarded_call.c`).
    #[cfg(test)]
    pub(crate) fn sf_kiln_guard_catches_code(code: u32) -> i32;
    fn sf_kiln_guarded_native_call(
        function: NativeFunction,
        context: *mut c_void,
        arguments: *const NativeValue,
        count: usize,
        results: *mut NativeResults,
        fault: *mut NativeFault,
    ) -> i32;
    fn sf_kiln_guarded_native_init(
        init: super::InitFunction,
        host: *const super::ModHost,
        accepted: *mut i32,
        fault: *mut NativeFault,
    ) -> i32;
}

/// The DLL's `ShroudforgeModNativeInit` under the guard: `Ok` its answer, `Err` the words of its fault (the mod's
/// native functions are then off, as after a fault in one of them). No line here: the DLL Manager logs the `Err` with the
/// DLL's path (native_dlls.rs), once.
///
/// # Safety
/// As for calling `init` itself.
#[cfg(windows)]
pub(crate) unsafe fn init(
    mod_id: &str,
    init: super::InitFunction,
    host: *const super::ModHost,
) -> Result<i32, String> {
    let mut fault = NativeFault::default();
    let mut accepted = 0;
    if unsafe { sf_kiln_guarded_native_init(init, host, &mut accepted, &mut fault) } != 0 {
        Ok(accepted)
    } else {
        let reason = off_words("ShroudforgeModNativeInit", &fault);
        record_off(mod_id, &reason);
        Err(reason)
    }
}

/// Calls `function` under the guard. `Err`: an exception in the mod's own code ended it (Windows only; elsewhere it is
/// called directly). An exception the guard does not take goes on to the host's guard (`kiln_guarded_call.c`).
///
/// # Safety
/// As for calling `function` itself.
pub(crate) unsafe fn call(
    function: NativeFunction,
    context: *mut c_void,
    arguments: *const NativeValue,
    count: usize,
    results: *mut NativeResults,
) -> Result<(), NativeFault> {
    #[cfg(windows)]
    {
        let mut fault = NativeFault::default();
        if unsafe { sf_kiln_guarded_native_call(function, context, arguments, count, results, &mut fault) } != 0 {
            Ok(())
        } else {
            Err(fault)
        }
    }
    #[cfg(not(windows))]
    {
        unsafe { function(context, arguments, count, results) };
        Ok(())
    }
}

/// Mods whose native functions faulted, with the words of their first fault.
static OFF: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// Why `mod_id`'s native functions are off, if they are.
pub(crate) fn off_reason(mod_id: &str) -> Option<String> {
    OFF.lock().unwrap_or_else(PoisonError::into_inner).get(mod_id).cloned()
}

/// Turns `mod_id`'s native functions off; true when they were on (the mod's first fault).
fn record_off(mod_id: &str, reason: &str) -> bool {
    let mut off = OFF.lock().unwrap_or_else(PoisonError::into_inner);
    if off.contains_key(mod_id) {
        return false;
    }
    off.insert(mod_id.to_owned(), reason.to_owned());
    true
}

/// "native function 'x' faulted: exception ... ShroudForge ended the call and turned ..."
fn off_words(what: &str, fault: &NativeFault) -> String {
    let words = describe(fault, module_of(fault.address));
    format!(
        "{what} faulted: {words}. ShroudForge ended the call and turned this mod's native functions off for the rest of \
         this session; the other mods run on"
    )
}

/// Turns `mod_id`'s native functions off after `function` faulted; returns the call's error text. The first fault is
/// logged once, as an error line in ShroudForge's log under the mod's id.
pub(crate) fn switch_off(mod_id: &str, function: &str, fault: &NativeFault) -> String {
    let reason = off_words(&format!("native function '{function}'"), fault);
    if record_off(mod_id, &reason) {
        tracing::error!(target: "shroudforge::runtime", mod_id = %mod_id, "{reason}");
    }
    reason
}

/// The Windows exception codes a native function can end with.
fn exception_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0xC000_0005 => "access violation",
        0xC000_0006 => "in-page error",
        0xC000_001D => "illegal instruction",
        0xC000_008C => "array bounds exceeded",
        0xC000_008E => "float division by zero",
        0xC000_0094 => "integer division by zero",
        0xC000_0095 => "integer overflow",
        0xC000_0096 => "privileged instruction",
        0xC000_00FD => "stack overflow",
        0xC000_0374 => "heap corruption",
        0xC000_0409 => "stack buffer overrun",
        0x8000_0003 => "breakpoint",
        0xE06D_7363 => "C++ exception",
        _ => return None,
    })
}

/// "exception 0xC0000005 (access violation: read of 0x10) at utl_native.dll+0x1A2B3C" (the words Kiln's own report of
/// a failed update uses, kiln-shroudforge update_failure.h). `module`: the DLL's file name and the offset, if any holds
/// the address.
pub(crate) fn describe(fault: &NativeFault, module: Option<(String, u64)>) -> String {
    let mut detail = exception_name(fault.code).unwrap_or_default().to_owned();
    if matches!(fault.code, 0xC000_0005 | 0xC000_0006) && fault.params >= 2 {
        let operation = match fault.info[0] {
            0 => "read",
            1 => "write",
            8 => "execute",
            _ => "access",
        };
        if !detail.is_empty() {
            detail.push_str(": ");
        }
        detail.push_str(&format!("{operation} of 0x{:X}", fault.info[1]));
    }
    let mut words = format!("exception 0x{:08X}", fault.code);
    if !detail.is_empty() {
        words.push_str(&format!(" ({detail})"));
    }
    match module {
        Some((name, offset)) => words.push_str(&format!(" at {name}+0x{offset:X}")),
        None => words.push_str(&format!(" at 0x{:X} (in no module)", fault.address)),
    }
    words
}

/// The file name (no folder) of the module that holds `address`, and the offset from its base.
#[cfg(windows)]
fn module_of(address: u64) -> Option<(String, u64)> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    if address == 0 {
        return None;
    }
    let mut module = std::ptr::null_mut();
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as usize as *const u16,
            &mut module,
        )
    };
    if found == 0 || module.is_null() {
        return None;
    }
    let mut path = [0_u16; 1024];
    let length = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return None;
    }
    let path = String::from_utf16_lossy(&path[..length]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned();
    Some((name, address - module as usize as u64))
}

#[cfg(not(windows))]
fn module_of(_address: u64) -> Option<(String, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_is_described_in_the_words_of_kilns_report() {
        let fault = NativeFault { code: 0xC000_0005, params: 2, address: 0x7FFC_1234_5678, info: [0, 0x10] };
        assert_eq!(
            describe(&fault, Some(("utl_native.dll".into(), 0x1A2B3C))),
            "exception 0xC0000005 (access violation: read of 0x10) at utl_native.dll+0x1A2B3C"
        );
        let write = NativeFault { info: [1, 0], ..fault };
        assert!(describe(&write, Some(("x.dll".into(), 0))).contains("(access violation: write of 0x0) at x.dll+0x0"));
        let bare = NativeFault { params: 0, ..fault };
        assert_eq!(describe(&bare, Some(("x.dll".into(), 0x20))), "exception 0xC0000005 (access violation) at x.dll+0x20");
        let unknown = NativeFault { code: 0x1234_5678, params: 0, address: 0xDEAD_0000, info: [0, 0] };
        assert_eq!(describe(&unknown, None), "exception 0x12345678 at 0xDEAD0000 (in no module)");
        let cpp = NativeFault { code: 0xE06D_7363, params: 0, ..unknown };
        assert!(describe(&cpp, None).starts_with("exception 0xE06D7363 (C++ exception) at "));
    }
}
