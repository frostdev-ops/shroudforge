#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Fail if upstream changes the exact unversioned bootstrap signatures Kiln supports."""
import pathlib
import re
root = pathlib.Path(__file__).resolve().parents[1]
src = (root / 'modules/entrypoints/loader/embedded.rs').read_text()
for symbol, args, result in [
    ('shroudforge_prepare_startup', 'game: *const u16', 'bool'),
    ('shroudforge_create', 'game: *const u16', '*mut RuntimeHandle'),
    ('shroudforge_update', 'handle: *mut RuntimeHandle, delta_seconds: f64,', 'bool'),
    ('shroudforge_destroy', 'handle: *mut RuntimeHandle', None),
]:
    suffix = r'\s*\{' if result is None else r'\s*->\s*' + re.escape(result) + r'\s*\{'
    pattern = re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn ' + symbol + r'\(\s*' + re.escape(args).replace(r'\ ', r'\s*') + r'\s*\)' + suffix
    if not re.search(pattern, src):
        raise SystemExit('bootstrap signature changed: ' + symbol)

# The host key feed (kiln/abi/input_host.h): the Rust definitions and the C declarations must name the same functions.
feed = (root / 'modules/hotkeys/host_input.rs').read_text()
header = (root / 'kiln/abi/input_host.h').read_text()
for symbol, args, result, c_decl in [
    ('shroudforge_input_host_version', '', 'u32', 'uint32_t shroudforge_input_host_version(void);'),
    ('shroudforge_input_host_begin', '', 'u32', 'uint32_t shroudforge_input_host_begin(void);'),
    ('shroudforge_input_host_raw_key', 'make_code: u32, flags: u32, vkey: u32', None,
     'void shroudforge_input_host_raw_key(uint32_t make_code, uint32_t flags, uint32_t vkey);'),
    ('shroudforge_input_host_window_key', 'wparam: usize, lparam: isize', None,
     'void shroudforge_input_host_window_key(uintptr_t wparam, intptr_t lparam);'),
    ('shroudforge_input_host_mouse_button', 'button: u32, down: u32', None,
     'void shroudforge_input_host_mouse_button(uint32_t button, uint32_t down);'),
    ('shroudforge_input_host_reset', '', None, 'void shroudforge_input_host_reset(void);'),
    ('shroudforge_input_host_end', '', None, 'void shroudforge_input_host_end(void);'),
]:
    suffix = r'\s*\{' if result is None else r'\s*->\s*' + re.escape(result) + r'\s*\{'
    pattern = re.escape('#[unsafe(no_mangle)]') + r'\s*pub extern "C" fn ' + symbol + r'\(\s*' + re.escape(args).replace(r'\ ', r'\s*') + r'\s*\)' + suffix
    if not re.search(pattern, feed):
        raise SystemExit('host key feed signature changed: ' + symbol)
    if c_decl not in header:
        raise SystemExit('kiln/abi/input_host.h does not declare: ' + c_decl)
version = re.search(r'const INPUT_HOST_VERSION: u32 = (\d+);', feed)
if not version or f'#define SHROUDFORGE_INPUT_HOST_VERSION {version.group(1)}u' not in header:
    raise SystemExit('host key feed version differs between host_input.rs and kiln/abi/input_host.h')

# The host's skip list (kiln/abi/host_skip.h): the Rust definition and the C declaration must agree.
skip_header = (root / 'kiln/abi/host_skip.h').read_text()
skip_pattern = re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn shroudforge_host_skip_packages\(\s*ids:\s*\*const u16\s*\)\s*->\s*bool\s*\{'
if not re.search(skip_pattern, src):
    raise SystemExit('host skip list signature changed: shroudforge_host_skip_packages')
if 'bool shroudforge_host_skip_packages(const uint16_t* ids);' not in skip_header:
    raise SystemExit('kiln/abi/host_skip.h does not declare: shroudforge_host_skip_packages')

# Kiln's restore-only entry (kiln/abi/restore_clean.h): the Rust definition and the C declaration must agree.
restore_header = (root / 'kiln/abi/restore_clean.h').read_text()
restore_pattern = (re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn shroudforge_restore_clean\(\s*game:\s*\*const u16,'
                   r'\s*reason:\s*\*mut std::ffi::c_char,\s*reason_size:\s*usize,?\s*\)\s*->\s*i32\s*\{')
if not re.search(restore_pattern, src):
    raise SystemExit('restore-only signature changed: shroudforge_restore_clean')
if 'int32_t shroudforge_restore_clean(const uint16_t* game, char* reason, size_t reason_size);' not in restore_header:
    raise SystemExit('kiln/abi/restore_clean.h does not declare: shroudforge_restore_clean')

# The step of a failed update (kiln/abi/update_step.h): the Rust definition and the C declaration must agree.
step_header = (root / 'kiln/abi/update_step.h').read_text()
step_pattern = (re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn shroudforge_kiln_update_step\(\s*out:\s*\*mut std::ffi::c_char,'
                r'\s*size:\s*usize,?\s*\)\s*->\s*usize\s*\{')
if not re.search(step_pattern, src):
    raise SystemExit('update step signature changed: shroudforge_kiln_update_step')
if 'size_t shroudforge_kiln_update_step(char* out, size_t size);' not in step_header:
    raise SystemExit('kiln/abi/update_step.h does not declare: shroudforge_kiln_update_step')

# Pre-start pass and live progress hook (kiln/abi/prepare_ahead.h): Rust definitions and C declarations must agree.
ahead_header = (root / 'kiln/abi/prepare_ahead.h').read_text()
ahead_norm = re.sub(r'\s+', ' ', ahead_header)
ahead_pattern = (re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn shroudforge_prepare_ahead\(\s*'
                 r'game:\s*\*const u16,\s*target:\s*\*const std::ffi::c_char,\s*'
                 r'progress:\s*Option<ShroudforgePassProgressFn>,\s*cancel:\s*Option<ShroudforgePassCancelFn>,\s*'
                 r'user:\s*\*mut std::ffi::c_void,\s*reason:\s*\*mut std::ffi::c_char,\s*reason_size:\s*usize,?\s*\)\s*->\s*i32\s*\{')
if not re.search(ahead_pattern, src):
    raise SystemExit('prepare-ahead signature changed: shroudforge_prepare_ahead')
for c_decl in [
    'typedef void (*shroudforge_pass_progress_fn)( const char* stage, const char* mod_id, const char* mod_name, uint32_t current, uint32_t total, void* user);',
    'typedef bool (*shroudforge_pass_cancel_fn)(void* user);',
    'int32_t shroudforge_prepare_ahead( const uint16_t* game, const char* target, shroudforge_pass_progress_fn progress, shroudforge_pass_cancel_fn cancel, void* user, char* reason, size_t reason_size);',
    'void shroudforge_set_pass_progress(shroudforge_pass_progress_fn progress, void* user);',
]:
    if c_decl not in ahead_norm:
        raise SystemExit('kiln/abi/prepare_ahead.h does not declare: ' + c_decl)
for define, value in [
    ('SHROUDFORGE_PREPARE_AHEAD_APPLIED', '1'),
    ('SHROUDFORGE_PREPARE_AHEAD_ALREADY_APPLIED', '0'),
    ('SHROUDFORGE_PREPARE_AHEAD_CANCELED', '2'),
    ('SHROUDFORGE_PREPARE_AHEAD_BUSY', '-1'),
    ('SHROUDFORGE_PREPARE_AHEAD_FAILED', '-2'),
]:
    if f'#define {define} {value}' not in ahead_header:
        raise SystemExit(f'kiln/abi/prepare_ahead.h missing or changed define: {define} {value}')
prog_pattern = (re.escape('#[unsafe(no_mangle)]') + r'\s*pub unsafe extern "C" fn shroudforge_set_pass_progress\(\s*'
                r'progress:\s*Option<ShroudforgePassProgressFn>,\s*user:\s*\*mut std::ffi::c_void,?\s*\)\s*\{')
if not re.search(prog_pattern, src):
    raise SystemExit('pass progress signature changed: shroudforge_set_pass_progress')
