/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge: run the start's ShroudForge asset pass outside the game
 * (`shroudforge_prepare_ahead`) and observe live per-mod pass progress (`shroudforge_set_pass_progress`).
 *
 * `shroudforge_prepare_ahead` takes the exact same path as `shroudforge_prepare_startup` (`phase = "startup"`,
 * `run_with_local_schema`, working baseline check, retry-without-failed-mod, prepared stamp, change journal), for an
 * explicit game folder and target (`"enshrouded"` or `"enshrouded_server"`), without starting a game process, loading
 * native mod DLLs, or starting standalone ShroudForge's Updater or controller. A subsequent game start finds the
 * prepared game files unchanged and reuses them.
 *
 * Optional exports: look up with GetProcAddress; a runtime without them runs the pass at game start as before.
 *
 * Rules for the host:
 *  - game: the game folder, UTF-16, NUL-terminated.
 *  - target: "enshrouded" (client) or "enshrouded_server" (server), ASCII/UTF-8, NUL-terminated.
 *  - Call `shroudforge_host_skip_packages` before `shroudforge_prepare_ahead`; it seals the list just like
 *    `shroudforge_prepare_startup`.
 *  - progress: optional callback receiving `(stage, mod_id, mod_name, current, total, user)` as UTF-8 strings (1-based
 *    `current` of `total` during stage `"mod"`, 0/0 otherwise; stages: `"prepare"`, `"mod"`, `"commit"`, `"done"`).
 *    May be NULL.
 *  - cancel: optional callback returning true to stop cleanly before committing live files. May be NULL.
 *  - reason / reason_size: optional UTF-8, NUL-terminated detail buffer, cut at a character boundary; may be NULL.
 *  - `shroudforge_set_pass_progress` registers a per-thread callback for `shroudforge_prepare_startup` called on the
 *    same thread; clear it with NULL before releasing `user`.
 */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define SHROUDFORGE_PREPARE_AHEAD_APPLIED 1          /* pass ran and wrote prepared game files (or restored clean) */
#define SHROUDFORGE_PREPARE_AHEAD_ALREADY_APPLIED 0  /* game files already match; nothing written */
#define SHROUDFORGE_PREPARE_AHEAD_CANCELED 2         /* stopped cleanly on cancel or game start; no half-written files */
#define SHROUDFORGE_PREPARE_AHEAD_BUSY -1            /* game running or asset lock held; nothing touched */
#define SHROUDFORGE_PREPARE_AHEAD_FAILED -2          /* pass failed (reason); recovery restored or kept clean files */

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*shroudforge_pass_progress_fn)(
    const char* stage,
    const char* mod_id,
    const char* mod_name,
    uint32_t current,
    uint32_t total,
    void* user);

typedef bool (*shroudforge_pass_cancel_fn)(void* user);

int32_t shroudforge_prepare_ahead(
    const uint16_t* game,
    const char* target,
    shroudforge_pass_progress_fn progress,
    shroudforge_pass_cancel_fn cancel,
    void* user,
    char* reason,
    size_t reason_size);

void shroudforge_set_pass_progress(shroudforge_pass_progress_fn progress, void* user);

#ifdef __cplusplus
}
#endif
