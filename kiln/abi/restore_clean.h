/* SPDX-License-Identifier: MIT
 * Kiln layer of frostdev-ops/shroudforge (0.2.0-dev.32.25): put ShroudForge's clean copy of the game data back, and do
 * nothing else (shroudforge-runtime.dll). For a host's start that runs no mod (Kiln's "Play once: Without mods"): the
 * game data of the last modded start's pass must not be what such a start runs on.
 *
 * Optional export: look it up with GetProcAddress; a runtime without it (upstream ShroudForge, fork builds before
 * 0.2.0-dev.32.25) has no restore-only entry, and the host runs nothing of ShroudForge's in such a start.
 *
 *  - game: the game folder, UTF-16, NUL-terminated. reason: UTF-8, NUL-terminated, cut to reason_size; may be NULL.
 *  - The clean pair (<stem>.kfc.bak, <stem>.kfc_resources.bak) goes back, in one transaction, only when ShroudForge's
 *    record of its last startup pass proves that the live pair is that pass's output over the clean copy present
 *    (<stem>.kfc.prepared.json: the header's SHA-256, the resource file, both backups, Steam's build id), that pass
 *    completed (state.json "assets" applied, of this target), no change of the game data is pending, and the clean copy
 *    passes the pass's own check, Steam's manifest included. The record of the output that goes away is removed first.
 *  - Nothing else: no settings or migrations, no updater, controller or helper, no package scan, no record of a pass,
 *    no recovery of an interrupted change. Call it instead of shroudforge_prepare_startup, never with it.
 *  - One info line in ShroudForge's log ("[restore-clean] ...").
 */
#pragma once
#include <stddef.h>
#include <stdint.h>

#define SHROUDFORGE_RESTORE_CLEAN_RESTORED 1   /* its last pass's output was proven, and the clean copy is back */
#define SHROUDFORGE_RESTORE_CLEAN_NOTHING 0    /* no pass on record, or the game data is the clean copy already */
#define SHROUDFORGE_RESTORE_CLEAN_UNTOUCHED -1 /* not proven (reason): nothing was written */
#define SHROUDFORGE_RESTORE_CLEAN_FAILED -2    /* proven, but the restore did not complete (reason): the pair as it was,
                                                  or ShroudForge's next start finishes the change */

#ifdef __cplusplus
extern "C" {
#endif

int32_t shroudforge_restore_clean(const uint16_t* game, char* reason, size_t reason_size);

#ifdef __cplusplus
}
#endif
