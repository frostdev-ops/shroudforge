//! Kiln layer (kiln/abi/update_step.h): what the running runtime's update was doing when it stopped.
//!
//! KR-4HAR (Kiln 0.2.0-dev.33.17, ShroudForge 1.8.5): the host's update loop stopped with "the runtime update failed"
//! while ShroudForge's own log said nothing, so neither the step nor the mod was known. `shroudforge_update` catches a Rust
//! panic and returns false without a word, and a fault in native code reaches only the host's guard. So:
//!  - the update marks each of its steps here (`enter`, `enter_mod`), one thread-local string, no allocation per turn
//!    once the string has grown;
//!  - a panic hook (installed once by `shroudforge_create`) keeps the message and location of a panic on this thread;
//!  - `shroudforge_update` logs one error line when it caught a panic (`stopped_line`), and the host may read the step
//!    after a fault (`shroudforge_kiln_update_step`).
//!
//! Nothing here changes what the update does.
use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::Once;

thread_local! {
    static STEP: RefCell<String> = const { RefCell::new(String::new()) };
    static PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

const MAX_STEP: usize = 160;
const MAX_PANIC: usize = 600;

fn set(write: impl FnOnce(&mut String)) {
    STEP.with(|step| {
        if let Ok(mut step) = step.try_borrow_mut() {
            step.clear();
            write(&mut step);
            if step.len() > MAX_STEP {
                let mut end = MAX_STEP;
                while !step.is_char_boundary(end) {
                    end -= 1;
                }
                step.truncate(end);
            }
        }
    });
}

/// The update is in `step` now (a fixed name, e.g. "loaded resource indexes").
pub fn enter(step: &str) {
    set(|text| text.push_str(step));
}

/// The update is in one mod's `callback` now: "mod <id>: <callback>".
pub fn enter_mod(id: &str, callback: &str) {
    set(|text| {
        let _ = write!(text, "mod {id}: {callback}");
    });
}

/// A new turn: no step yet, and no panic of an earlier turn (one a Lua `pcall` caught, say) is taken for this one's.
pub fn begin_turn() {
    set(|_| {});
    PANIC.with(|panic| {
        if let Ok(mut panic) = panic.try_borrow_mut() {
            *panic = None;
        }
    });
}

/// The turn completed: a fault after it (the host's next native tick, say) is not this update's.
pub fn end_turn() {
    set(|_| {});
}

/// The step the update is in, "" outside one.
pub fn current() -> String {
    STEP.with(|step| step.try_borrow().map(|step| step.clone()).unwrap_or_default())
}

/// Copies `current()` into `out` (UTF-8, NUL-terminated, cut at a character boundary to `size`); returns its full length.
///
/// # Safety
/// `out` is null or points at `size` writable bytes.
pub unsafe fn copy_current(out: *mut std::ffi::c_char, size: usize) -> usize {
    let step = current();
    if !out.is_null() && size > 0 {
        let mut length = step.len().min(size - 1);
        while !step.is_char_boundary(length) {
            length -= 1;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(step.as_ptr(), out.cast::<u8>(), length);
            *out.add(length) = 0;
        }
    }
    step.len()
}

/// Installs the panic hook once: it keeps the panic's message and location for this thread, then calls the hook that
/// was there before (Rust's default one prints to stderr, which the game has not got).
pub fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic without a text".to_owned());
            let mut text = one_line(&message, MAX_PANIC);
            if let Some(location) = info.location() {
                let _ = write!(text, " at {}:{}:{}", short_file(location.file()), location.line(), location.column());
            }
            PANIC.with(|panic| {
                if let Ok(mut panic) = panic.try_borrow_mut() {
                    *panic = Some(text);
                }
            });
            previous(info);
        }));
    });
}

/// The panic this thread's hook saw last in this turn, taken.
pub fn take_panic() -> Option<String> {
    PANIC.with(|panic| panic.try_borrow_mut().ok().and_then(|mut panic| panic.take()))
}

/// The error line `shroudforge_update` writes when its update stopped on a Rust panic: the step, the panic's text and
/// where it was raised (`detail`: the payload's text when the hook saw nothing).
pub fn stopped_line(step: &str, panic: Option<&str>, detail: &str) -> String {
    let what = match panic {
        Some(text) => text.to_owned(),
        None => one_line(detail, MAX_PANIC),
    };
    if step.is_empty() {
        format!("Runtime update stopped on a Rust panic: {what}; the Lua runtime stops (Kiln runs on)")
    } else {
        format!("Runtime update stopped on a Rust panic in {step}: {what}; the Lua runtime stops (Kiln runs on)")
    }
}

/// One printable line of at most `max` bytes.
fn one_line(text: &str, max: usize) -> String {
    let mut line = String::with_capacity(text.len().min(max));
    for c in text.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if line.len() + c.len_utf8() > max {
            line.push_str("...");
            break;
        }
        line.push(c);
    }
    line
}

/// A source path without the build machine's folders: "modules/..." or "<crate>-<version>/src/..." for a dependency.
fn short_file(file: &str) -> String {
    let file = file.replace('\\', "/");
    if let Some(at) = file.find("/registry/src/") {
        let rest = &file[at + "/registry/src/".len()..];
        return rest.split_once('/').map_or(rest, |(_, crate_path)| crate_path).to_owned();
    }
    if let Some(at) = file.rfind("/modules/") {
        return file[at + 1..].to_owned();
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_one_bounded_line_and_end_with_the_turn() {
        begin_turn();
        assert_eq!(current(), "");
        enter("loaded resource indexes");
        assert_eq!(current(), "loaded resource indexes");
        enter_mod("flameborn-skills", "on_update");
        assert_eq!(current(), "mod flameborn-skills: on_update");
        enter_mod(&"x".repeat(400), "on_update");
        assert!(current().len() <= MAX_STEP);
        end_turn();
        assert_eq!(current(), "");
    }

    #[test]
    fn the_host_reads_the_step_cut_at_a_character_boundary() {
        enter("mod ä: on_update");
        // room for "mod ä" (6 bytes) and its NUL; a byte less cuts before the "ä"
        let mut buffer = [0x7f_i8 as std::ffi::c_char; 7];
        let full = unsafe { copy_current(buffer.as_mut_ptr(), buffer.len()) };
        assert_eq!(full, "mod ä: on_update".len());
        let text = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_str().unwrap();
        assert_eq!(text, "mod ä");
        assert_eq!(unsafe { copy_current(std::ptr::null_mut(), 0) }, full);
        let mut short = [0x7f_i8 as std::ffi::c_char; 6];
        unsafe { copy_current(short.as_mut_ptr(), short.len()) };
        assert_eq!(unsafe { std::ffi::CStr::from_ptr(short.as_ptr()) }.to_str().unwrap(), "mod ");
        end_turn();
    }

    #[test]
    fn a_panic_is_kept_with_its_location_and_cleared_by_the_next_turn() {
        install_panic_hook();
        begin_turn();
        enter_mod("demo", "on_update");
        let caught = std::panic::catch_unwind(|| panic!("index out of\nrange"));
        assert!(caught.is_err());
        let panic = take_panic().expect("the hook kept the panic");
        assert!(panic.starts_with("index out of range at modules/mod-runtime/kiln_update_step.rs:"), "{panic}");
        let line = stopped_line(&current(), Some(&panic), "unused");
        assert!(line.starts_with("Runtime update stopped on a Rust panic in mod demo: on_update: index out of range at "), "{line}");
        assert!(line.ends_with("; the Lua runtime stops (Kiln runs on)"), "{line}");
        let _ = std::panic::catch_unwind(|| panic!("an earlier, caught one"));
        begin_turn();
        assert_eq!(take_panic(), None);
        assert_eq!(
            stopped_line("", None, "payload\ttext"),
            "Runtime update stopped on a Rust panic: payload text; the Lua runtime stops (Kiln runs on)"
        );
    }

    #[test]
    fn source_paths_lose_the_build_machines_folders() {
        assert_eq!(
            short_file("C:\\Users\\b\\.cargo\\registry\\src\\index.crates.io-1949cf8c6b5b557f\\mlua-0.10.3\\src\\state.rs"),
            "mlua-0.10.3/src/state.rs"
        );
        assert_eq!(short_file("/home/k/sf/modules/mod-runtime/lua/x.rs"), "modules/mod-runtime/lua/x.rs");
        assert_eq!(short_file("modules/mod-runtime/lua/x.rs"), "modules/mod-runtime/lua/x.rs");
    }
}
