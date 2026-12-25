# ShroudForge for Kiln (the `kiln` branch of frostdev-ops/shroudforge)

This fork is ShroudForge ([bonsaibauer/shroudforge](https://github.com/bonsaibauer/shroudforge), MIT) with a thin
Kiln layer in this `kiln/` folder. Kiln ships the runtime built from it as a separate component,
`<game>/kiln/plugins/shroudforge/`. Kiln's own MIT plugin `kiln-shroudforge.dll` drives it through the runtime's exported
C functions. With a setting, it drives the player's installed ShroudForge instead. Kiln-side docs:
`docs/kiln/shroudforge-compat.md` in the Kiln repo.

## Layout

| Path | What |
|---|---|
| `kiln/build.sh [OUT]` | builds the SF web UI (vite), `shroudforge-runtime.dll` (`cargo xwin`, crate `shroudforge-modloader`), and `kfc-runtime.dll` (CMake with clang-cl); stages `OUT/shroudforge/` with the profiles, the bundled mods (none since upstream 1.8.2), `version.json`, licences, `NOTICE.txt` and `SOURCE.txt` |
| `kiln/native/CMakeLists.txt` | wraps upstream's `modules/game-runtime/native` for the cross build; since 1.8.5 upstream builds `kfc-runtime` as an object library for its one `dbghelp.dll`, so this file links those objects into Kiln's own `kfc-runtime.dll` (target `kfc-runtime-dll`, exports from `KFC_RUNTIME_API`, not upstream's `.def`) |
| `kiln/cmake/clang-cl-xwin.cmake` | the toolchain file (a copy of Kiln's) |
| `kiln/sync-upstream.sh` | merges an upstream release branch, rebuilds, tests |
| `kiln/UPSTREAM-VERSION` | the upstream release merged into `kiln` (written into `version.json`; `build.sh` checks that it names the same MAJOR.MINOR.PATCH release as `VERSION`, which the runtime compiles in for mods' release requirements) |
| `kiln/UPSTREAM-PATCHES.md` | every edit to an upstream file, one line each |

## The interface Kiln drives

`shroudforge-runtime.dll`: `shroudforge_prepare_startup(const wchar_t* game_root) -> bool`,
`shroudforge_create(root) -> handle`, `shroudforge_update(handle, double dt) -> bool`, `shroudforge_destroy(handle)`.
`kfc-runtime.dll`: `KfcRuntimeAbi`, `KfcRuntimeInitialize`, `KfcRuntimeTick`, `KfcRuntimeShutdown`,
`KfcRuntimeStatus` (`modules/game-runtime/native/abi/runtime_api.h`, ABI 12). These are the functions ShroudForge's own
bootstrap calls (in `winmm.dll` up to 1.8.4, inside its one `dbghelp.dll` since 1.8.5). If upstream changes them,
`kiln-shroudforge` (in Kiln) must follow, and `sync-upstream.sh` fails loudly.

Since 1.8.5 upstream ships one entry DLL, `dbghelp.dll`: the dbghelp proxy, the bootstrap, the Rust runtime (now a
static library) and the native runtime (an object library), with its exports from a generated `.def`. Kiln keeps the two
DLLs above: `kiln/build.sh` builds `shroudforge-modloader` as a `cdylib` with `cargo xwin rustc --crate-type cdylib`
and `kfc-runtime.dll` from the object library (`kiln/native/CMakeLists.txt`), then checks both export tables. Upstream's
Rust code looked for the native runtime in `dbghelp.dll` by name, which in a game that runs Kiln is Windows' own; the
Kiln layer's `shroudforge_loader_config::kiln_native_runtime::module()` answers the module that exports `KfcRuntimeAbi`
(upstream's own entry DLL, else Kiln's `kfc-runtime.dll`). An installed upstream ShroudForge 1.8.5 or newer cannot be
driven by Kiln: its runtime lives in its `dbghelp.dll` (Kiln's `contract.h` `runtime_in_dbghelp`).

## Engine hooks through the host (dev.21)

`kfc-runtime.dll` hooks up to six places in the game's code (the profile's `hooks`: game_thread, entity_manager,
world_prop_update, world_actor_placement, world_building_dispatch, world_cursor). Alone it scans the live code and
refuses a place whose bytes another DLL already changed. A host that owns the game's hooks can offer a table before
`KfcRuntimeInitialize`:

```
KfcRuntimeSetHost(const KfcRuntimeHost*)   // modules/game-runtime/native/abi/runtime_host.h, optional export
```

`find_signature` looks in the exe file's bytes and checks the profile's original bytes there, `install_hook` places the
hook (the callback gets the registers of its kind), `remove_hook` takes it away. Kiln's `kiln-shroudforge.dll` does this
with `kiln.hooks` v2. A host that never calls it, such as ShroudForge's own `winmm.dll` bootstrap, gets the behaviour of
upstream unchanged. Test: `cmake --build <dir> --target kfc-runtime-test-engine-hooks`, then run
`bin/kfc-runtime-test-engine-hooks.exe` under Wine (`kiln/native/tests/`).

## Voxel writes through the host (dev.31)

`runtime.world.voxel.write` normally resolves the game's block writer itself: from the registered terraforming impact it
reads the game's code down to the writer, and refuses ("voxel write was rejected before changing the world") when a
function on that path carries a hook or the exe file cannot be compared with the loaded code. Under Kiln that path is
always hooked. A host table that also fills `voxel_write_ready` and `voxel_write` (`abi/runtime_host.h`, inside the
offered `size`) takes the write and its availability instead; SF then never resolves its own writer. Kiln writes through
`kiln.build` on the server world's thread with the same outcome codes (0 written, 1 refused before any change, 2 put
back, 3 uncertain) and logs every refusal. A host without them, or SF's own `winmm.dll` bootstrap, keeps upstream's
writer. Test: `kfc-runtime-test-engine-hooks` (section "voxel writer").

## The host's own code changes (Kiln 0.2.0-dev.32.19, sf-hostpatch)

The native runtime's original-code reader compares the loaded code with the exe file before a contract may use it
(`code-inventory/resolve_original_call_graph.cpp`): a change it cannot explain refuses the whole file (then every
function is read live, and one whose entry jumps out of the image cannot be read), a mid hook holds its function, and
evidence that differs later drops the contract. Kiln changes the game's code for its mods (kiln.hooks' links and
patches, kiln-content's stack and level guards), so with Kiln Auto Loot's bigger stacks and kiln-gameplay's PlaceProp
hooks `runtime.world.entity.spawn` stayed "not ready". A host table that also fills `code_changes_generation` and
`code_changes` (`abi/runtime_host.h`, inside the offered `size`) lists those changes (rva, original and installed bytes).
The reader then reads such a range as the file's bytes, but only while the range holds exactly the installed bytes over
exactly the file's own, inside the file's executable sections (`code-inventory/kiln_host_code.h`); another module's
change, or a host change over one, is judged as before. Kiln records a change before it writes it and the reader asks
the generation after each read, so a change made after the file check (a setting switched on later) never counts as a
difference. Tests: `kiln/native/tests/test-host-code.sh` (portable, with the file check), `kfc-runtime-test-host-code`
(Windows: the real reader against an exe and its file, one process per case) and `kfc-runtime-test-engine-hooks`
(section "host code changes").

## Profile selection without a loop (Kiln 0.2.0-dev.32.8, sf-guard)

Upstream's `KfcRuntimeTick` runs `ResourceRuntime::Initialize` every two seconds while no resource profile is loaded
(1.7.8, so the read-only live layout proof of an automatic beta profile can finish once engine registries exist). Each
run read the catalog and ran game-profile discovery in full (exe read and SHA-256, baseline lookup, diagnostics report)
under the resource lock. On a game build with no profile nothing can change, and the loop ran for the whole session:
on Kiln 0.2.0-dev.32.6 with client 27063612 about 170 ms of discovery every 2 s (a start freeze seen that day was the
game's own swapchain under XWayland, not this loop). The start also ran discovery twice for one exe
(execution profile, then resource profile).

- `profiles/installed_profiles_memo.h`: `ReadInstalledProfiles` keeps its last read for the same process, target and
  complete image identity while the catalog is unchanged (loader configuration plus every profile file a read parses,
  by path, size and last-write time; `beta_` files and `mod-profiles` do not count). Discovery runs once per start.
  `fresh_discovery` (new parameter, default false) reads again regardless.
- `loaded-resources/resource_profile_retry.h` and `ResourceRuntime::Tick` (replaces the timer in `KfcRuntimeTick`): a
  failed selection is `final` for the session unless discovery says `unresolved` + `image-equivalence-not-established`
  (`live-proof`). A final result looks at the catalog's identity every 2 s and selects again when it changed, at most 3
  times per session. The live proof is retried with a fresh discovery after 2, 4, 8 ... 60 s, at most 10 times, then
  `exhausted`. An unloaded resource runtime's `Status()` adds `reason`, `final` and `retry`.

Kiln itself also stops loading any ShroudForge runtime on a game exe without an exact profile (Kiln's
`native/plugins/shroudforge/src/profile_gate.h`), so an installed upstream runtime never reaches the loop either.
Test: `kiln/native/tests/test-profile-retry.sh` (host compiler, ASan/UBSan) or the clang-cl target
`kfc-runtime-test-profile-retry`. Evidence: `docs/evidence/runtime/2026-12-01-sf-guard-profile-retry.en.md`.

## No startup mod, no write to the game files (Kiln 0.2.0-dev.32.8, hang-326)

`run_startup` runs the pass when no startup mod is on but an earlier pass is on record. That is how the clean copy goes
back after the last startup mod is switched off. The pass then committed "0 changed resources" over the game files, and
the writer (`KFCWriter::finalize`) still published the archive again: one more resource chunk, empty and padded to
4096 bytes, and the container list padded to a power of two with 0-byte `.dat` files. On the owner's first start after
the 2026-12-01 update (client 27063612, 56 containers) that meant 64 containers and `_056`..`_063.dat`, so the files
were no longer Steam's even though no mod had changed anything.

`apply_asset_mods.rs` now skips the run when the environment has no startup package (`requires_pregame`). It still
restores or takes the clean copy, and records the pass as before (`applied`, `mods: []`, the prepared stamp, the change
journal), so the game files are the clean copy byte for byte. One `startup-assets` line says so. Tests:
`cargo test -p shroudforge-modloader --lib kiln_baseline_tests` (`no_startup_mod_after_a_game_update_leaves_steams_files_as_they_are`,
`switching_the_last_startup_mod_off_puts_the_clean_copy_back_byte_for_byte`; both red before).

## Keyboard shortcuts through the host (dev.24)

`shroudforge.input.is_keybind_down` and `was_keybind_pressed` take key state from a hidden child process,
`<game>/shroudforge/shroudforge.exe --keyboard-input`. Kiln's bundled component has no `shroudforge.exe`, so without an
installed ShroudForge every mod keybind answered "not held". A host that sees the game window's input can feed the
state itself:

```
shroudforge_input_host_version()                       // 1
shroudforge_input_host_begin()                         // before shroudforge_create; 0 = SF's own input already runs
shroudforge_input_host_raw_key(make_code, flags, vkey) // one RAWKEYBOARD record of WM_INPUT, unchanged
shroudforge_input_host_window_key(wparam, lparam)      // WM_KEYDOWN/UP, WM_SYSKEYDOWN/UP, unchanged
shroudforge_input_host_mouse_button(button, down)      // 1 left, 2 middle, 3 right, 4, 5
shroudforge_input_host_reset()                         // the game window lost the keyboard focus
shroudforge_input_host_end()
```

They are optional exports of `shroudforge-runtime.dll`, declared with the host's rules in `kiln/abi/input_host.h`
(code in `modules/hotkeys/host_input.rs` and `host_keyboard.c`). Keys are translated with SDL's own Windows scan-code
table, so a key gets the `SDL:<n>` code that ShroudForge's settings store. While a host feeds, the runtime starts
neither the helper process nor SDL input. Calls run one at a time, from any thread. Key names for
`shroudforge.input.keybind_label` come from the system keyboard layout. A host that never calls `begin`, such as ShroudForge's own `winmm.dll` bootstrap, gets the behaviour
of upstream unchanged. `kiln/build.sh` fails when the built DLL lacks one of these exports; `kiln/check-contract.py`
compares the Rust definitions with the header. Tests: `cargo xwin test -p shroudforge-hotkeys --target
x86_64-pc-windows-msvc` with Wine as the runner (no game, no window).

When the helper does start (an installed ShroudForge's `shroudforge.exe`, no host feed), it starts with the game's own
rights: `__COMPAT_LAYER` is `RunAsInvoker` plus the inherited layers other than `RunAsAdmin`, `RunAsHighest` and
`RunAsInvoker` (`invoker_compat_layers`, Kiln 0.2.0-dev.33.18). A `shroudforge.exe` marked "Run this program as an
administrator" failed with error 740 from a game that runs without those rights, and every keybind read "not held".
Test: `kiln_compat_layer_tests` (host).

## Game updates without the Updater (dev.24)

ShroudForge patches the game archives from working backups, `<stem>.kfc.bak` and `<stem>.kfc_resources.bak`. After a
game update those belong to the previous game version. ShroudForge then has `shroudforge-updater.exe` move them to its
recycle bin and captures new ones from the updated game files. Kiln's bundled component has no Updater, so that step
failed with "ShroudForge Updater is unavailable", asset preparation failed on every start after a game update, and
asset mods stayed off until someone deleted the backups by hand.

In a game folder without ShroudForge's Updater (`shroudforge/shroudforge-updater.exe`), the runtime now moves the
outdated pair itself, to `<game>/shroudforge/backups/outdated-working-baseline/<stem>/<size>-<mtime of the header
backup>/`, and goes on as upstream does: new backups from the current game files, then the patch. Only the Updater
counts, as for the post-install migrations: a `shroudforge/shroudforge-runtime.dll` left without it (Kiln Doctor's
`set-aside-loader` moves only the proxy DLLs next to the game) has no Updater to ask either (0.2.0-dev.33.15; before,
that file kept the refusal). Details (`modules/game-files/set_aside_working_baseline.rs`):

- kiln-eml's seal `<stem>.kfc.bak.integrity` and the runtime's record `<stem>.kfc.baseline.json` move with the pair
  they describe. Left behind, the seal would no longer match the new pair and kiln-eml would refuse the pair. kiln-eml
  treats an unsealed pair by its own rule: it compares the backup with the live resource file and seals the pair when
  they agree.
- The header backup moves last. A start after an interrupted move still sees an outdated header backup and continues
  in the same folder. The other order could leave an old companion beside a new header backup.
- Only the newest whole pair is kept. A header backup set aside without its companion is kept beside it, never in its
  place (at most two generations).
- The backups, the seal, the record and the folders from `<game>/shroudforge` down must be regular files and folders;
  a link among them is refused before a file moves. The game folder itself and what lies above it are not judged.
- A new backup appears under its name only when its copy is complete (`<name>.partial` until then), so a start that
  ends during the copy of the 200 MiB resource file cannot leave a half backup that a later start restores from.

With ShroudForge's Updater in the game folder (a standalone installation's, also one left beside Kiln's bundle)
nothing changes: that Updater and its recycle bin are used, with upstream's messages. It moves only the pair (kiln-eml's
seal stays), and an Updater older than 1.7.4 knows no such request, so the pass fails there until ShroudForge is
updated or its Updater removed. Tests: `cargo test -p shroudforge-game-assets` (host, also under Wine)
and `outdated_working_backups_are_replaced_without_an_updater` in `shroudforge-modloader` (Wine).

## An Updater with post-install steps to run (1.8.5, dev.33.18)

Every request to ShroudForge's Updater first runs the post-install steps of the release it installed, when its queue
does not name that release as done (`maintenance_jobs::run_after_install`). Since 1.8.5 one of them,
`migration.legacy-shroudforge-dlls` (it runs after every install), waits until no Enshrouded process of the game folder
runs and then moves `winmm.dll`, `dinput8.dll`, `shroudforge/shroudforge-runtime.dll` and `shroudforge/kfc-runtime.dll`
to ShroudForge's recycle bin when one of its two latest update records lists them, by name. Asked from inside the game,
the start would wait for the Updater and the Updater for the game; once the game was ended, Kiln's `dinput8.dll` could go.
The Updater runs those steps right after an install and first thing when it is opened, so they are pending at a game
start only when that failed or was put off.

While they are pending (`shroudforge_loader_config::kiln_updater::pending`: the Updater is installed, state.json's
`updates` names an installed release as the Updater's `read_install_receipt` reads it, and `update-queue.json`'s
`lastAfterInstall` names another or none), the runtime's start does not ask the Updater:
`run_post_install_migrations` runs the hosted migration instead and logs a warning that says to open the Updater once
with the game closed; the config controller is not started; the outdated working backups after a game update are set
aside as without an Updater (`set_aside_without_updater`). Without an Updater, or with its queue naming the installed
release, nothing changes. Tests: `kiln_updater_after_install_tests` (loader-config, host),
`an_updater_with_post_install_steps_to_run_is_not_asked` (game-assets, host) and
`an_updater_with_post_install_steps_to_run_is_not_asked_from_inside_the_game` (modloader, Wine).

## The Updater's controller (dev.33.25, KR-2QZ6)

Upstream's runtime starts `shroudforge/shroudforge-updater.exe --controller` at every start when that file is there and
updates are on (`start_updater_controller.rs`). The controller checks for mod and system updates on a timer and
carries out the Updater's control actions (`control.actions` in `modloader-config.json`, `UPDATER_CONTROL_ACTIONS`).
Next to Kiln, that Updater is a standalone ShroudForge's own, upstream's build: its due-check queued a standalone system
update (`automatic.queueUpdates`, on by default), and installing that update put ShroudForge's own loader (1.8.5:
`dbghelp.dll`) back in the game folder, which restored old backups over the game's files at every start (player report
KR-2QZ6, Kiln Doctor's verify loop).

The runtime's start now calls `kiln_updater_controller` instead (`embedded.rs`), which starts nothing and, with an
Updater in the game folder, logs one `config-controller` info line saying that Kiln's ShroudForge does not start it.
Kiln updates the runtime it bundles. Without an Updater nothing changes (upstream started nothing there either), and the
post-install migrations (`run_post_install_migrations`, the section above) are unchanged: they ask the Updater with
`--request`, not the controller.

What else the controller did, and what is left:
- The Updater's control actions (`checkUpdates`, `queueSystemUpdate`, `installMod`, ...) written into
  `modloader-config.json` stay unclaimed, as they always did with Kiln's bundle alone (no Updater). Nothing in
  ShroudForge or Kiln writes them; they are for outside tools.
- The Modloader window's Updates page does not use the controller. Kiln starts that window from the standalone
  installation's own `shroudforge.exe --module-ui` (upstream's build, not this fork), and its buttons ask the Updater
  directly (`--request`, `--open-window`). While Kiln hosts this runtime (`kiln_system_update_guard.rs`, active only
  when `kiln-shroudforge.dll` is loaded and this module is not standalone `dbghelp.dll`: once at startup, via a
  stat-cached non-blocking check every 1.5 s during play, and at exit before the game closes), it cancels running
  standalone system update or repair runs (`cancel-system-update` + `run.cancelRequested`, deferring while a
  non-cancellable step is installing), cancels only the system item(s) in a mixed run so `mod`, `modpack`, `schematic`,
  `uninstall` and `maintenance` installs continue untouched, drops unowned queued `system` / `installer`
  (`install-latest`, `install-staged`) entries and orphaned staged files when no worker runs, and writes one atomic
  localized warning notice into `shroudforge/state.json` (`events["kiln-system-update-blocked.json"]`, preserving
  damaged or locked `state.json`). With the game closed, a player who runs standalone `shroudforge.exe` directly still
  installs through that app (Kiln does not ship its own window or Updater); Kiln Doctor's check before Play and the
  Doctor page catch the resulting `dbghelp.dll` and offer to set it aside.
- "Use my installed ShroudForge" runs the player's own runtime, with its own Updater behaviour.

Test: `a_host_bundled_runtime_never_starts_the_updaters_controller` (modloader, Wine).

## A working baseline that is not the source of the game files (dev.30.7)

Before every startup pass ShroudForge copies `<stem>.kfc.bak` and `<stem>.kfc_resources.bak` over the game files. It
checked only the header backup's version tag and archive format, so a header backup from before a game update that
kept the tag went back over the updated files, and the pass failed with "failed to fill whole buffer" (the old header
pointed past the end of the resource file). Nothing tied the companion to its header either.

`check_working_baseline` (`modules/mod-runtime/startup/verify_working_baseline.rs`) now decides before the pass:

- **Restore** only a whole pair that is the source of the game files. Whole: both backups are the pair recorded in
  `<stem>.kfc.baseline.json` when it was made (size, last-write time and SHA-256 of each,
  `modules/game-files/record_working_baseline.rs`); a pair without a record (made before) must at least hold the
  header backup's resource data in its companion, and is recorded once restored. Source: the live header is the header
  backup, or was built over it (its containers, resource chunks and contents unchanged, only additions after them, as
  every incremental `KFCWriter` writes).
- **Set aside and make anew** when the pair is not the source of the game files (an update or Steam's file check
  wrote them), when it is of another game version (ShroudForge's own rule), or when it is not whole while the game's
  header is its own header: the pair moves away as after a game update (`working_baseline`, the record with it) and
  `capture_working_baseline` copies both game files, then records them. One `startup-assets` warning says why:
  `ShroudForge: its clean copy of the game data (<stem>.kfc.bak, <stem>.kfc_resources.bak) was not used: <why>. It was
  set aside and a new clean copy was made from the game's current files`.
- **Refuse** when no clean copy is left: the game files carry mods built from a pair that is not whole, the game
  files are what the last pass of this runtime left (`prepared_stamp::left_live_header`, read before the pass removes
  that record), or the game's own header points past the end of its resource file. The pass fails with the reason and
  "Verify the game files in Steam (or update the server files with SteamCMD's validate), then start again";
  `recover_failed_startup` refuses the same pair (`restore` makes the check too) and leaves every file as it is.

Tests (Wine): `startup::verify_working_baseline` (5), `baseline_record` (3), and `kiln_baseline_tests` (2): whole
startup passes on a small archive, one after an update that kept the version tag (red before: the old pair went back),
one with a companion too short for its header under modded game files (red before: it was copied over them).

## EML manifests with null optional metadata (dev.30.7)

EML reads its manifest into a type whose `description`, `license`, `icon` and `dependencies[].optional` are optional
(`Option`), so `null` there means "not given". ShroudForge's manifest schema allowed null only for `license` and
`icon`: a package with `"description": null` was refused with "mod: null is not of type string". The schema now takes
null for `description` and `dependencies[].optional` too (`modules/modloader/manifest/manifest.schema.json`; the
parsed manifest already had `Option` fields), and every schema error names the field it is about after the document
(`modules/loader-config/validate_document.rs`): `mod: /description: false is not of type "string"`,
`mod: /dependencies/0/optional: "yes" is not of types "boolean", "null"`. Errors of the whole document (a missing
required field) read as before. `authors`, `capabilities` and `dependencies` stay non-null: EML refuses null there as
well. Tests (Wine): `kiln_manifest_tests` (2, red before), through `ModRegistry::load`.

## Large asset walks keep their Lua values in Lua's registry (dev.30.7)

Every `mlua::Value` that holds a Lua object (a string, table, function or userdata) pins one slot of mlua's auxiliary
stack while it lives, and that stack has about a million slots; past them mlua panics with "cannot create a Lua
reference, out of auxiliary stack space". The values of an asset tree kept one such value for every child a mod
visited (the caches of the game's structs, arrays and variants), a value a mod made one per field and element, and a
resource one for its `data`, so a startup mod that walked a large asset (Forged and Found 0.16.1 on a player's Steam
Deck) ran the whole pass into that panic, and the game started without its asset mods. A walk over 350,000 plain
recipe records, with no mod code, reproduces the exact count (`used 1000194 slots`). Upstream 1.8.1 has the same code.

`StoredLuaValue` (`modules/mod-runtime/lua/stored_lua_value.rs`) keeps such a value in Lua's registry, which has no
such limit, and loads it as a short-lived `mlua::Value` for each operation: the same Lua object every time, so identity
(`rawequal`) and edits made through it hold. nil, booleans and numbers stay plain. The entry is freed when its last
holder drops while the state lives, so a released tree is collected as before; copies share strings and clone userdata
as `try_clone_lua_value` does.

The type metadata `game.types` hands out lives as long as the session, so it is held the same way: each type
(`session/mod.rs` `types`), the caches of `lua/bindings/game/types.rs` (`struct_fields`, `enum_fields`, `attributes`),
and the read-only maps and arrays they are made of (`lua/readonly_collections.rs`: byte keys, `StoredLuaValue` values).
Read whole for the game's 12,658 types (39,163 struct fields, 6,119 enum fields, 10,542 type attributes), it held about
695,000 slots, most of the stack, for the rest of the session.

Tests (host): `lua::resource_values::tests`: a walk over 350,000 game recipes and a mod-made copy of as many (red before
with the player's panic), the references a walk holds (red before: 3002 for 1,000 recipes, 150002 for 50,000; now
under 64 whatever the size, and the registry back to its count once the tree is released), identity, edits, copies,
removal. `lua::bindings::game::kiln_types_tests`: all the metadata of 200 and 2,000 struct types read twice (red
before: 25,437 and 254,037 references; now under 64), and the values, their order and identity (`rawequal`) as before.

## A panic in the startup pass: one plain line (dev.30.7)

The startup pass logged a Rust panic as "Rust panic during startup asset preparation: " and the panic's message, which
named no mod, meant nothing to a player and could run over several lines. `LuaModRunner::run` now runs each package's
entrypoint under `PregameModPanic::name_package` (`modules/mod-runtime/startup/name_failing_mod.rs`): a panic there
unwinds on with the package's name. `report_startup_panic` (`modules/entrypoints/loader/asset_preparation/`, the
loader's panic branch in `embedded.rs`) logs one error line, which the record of the pass keeps as its `error`:
`ShroudForge stopped preparing mod assets because of an internal error while running Forged and Found` (the name a
player sees, the id when it is blank, on one line, at most 80 characters; without "while running" for a panic outside
a package), and the panic's message on an info line of its own for a bug report (`Internal error detail, for a bug
report: ...`, one line, each absolute path in it cut to its last two components, `state/extra.rs:287` or
`Enshrouded\enshrouded.kfc`, so neither the build machine's folders nor a player's reach a log a player shares). A
panic is ShroudForge's own failure, so the pass is not run again without the package; the recovery (saved baseline, the
game starts without the pass) is upstream's. Tests (host): `name_failing_mod`, `report_startup_panic` (the paths:
Windows, Wine, verbatim, Unix, quoted, with spaces, two in one message), and
`kiln_retry_tests::a_panic_in_the_pass_leaves_one_readable_reason_and_the_saved_baseline`.

## One failing startup mod no longer costs the others (dev.29.18)

ShroudForge writes the packages that need the game data changed (a `patch` part, or `export` without a runtime part)
into the archives in one pass before the game starts. Upstream puts the game data back after a failed pass and starts
the game with none of those packages. One package whose own check failed (in a player's report, a clash with another
mod that had changed the localization it looked for) cost every other one.

When the pass fails in one package's own entrypoint, the pass now runs once more without it
(`asset_preparation/retry_without_failed_mod.rs`): from the clean baseline, as every pass starts, with that package
treated as switched off (`ModEnvironment::without`), so the packages that need it drop out too. Once only: no loop, no
search.

- Retried: an error raised by a package's entrypoint while the pass runs it (`LuaModRunner::run` names the package,
  `PregameModError`), such as its own `error(...)` or `assert`, a Lua error, a missing `src/mod.lua`.
- Not retried, upstream's behaviour unchanged: an I/O error (`std::io::Error`) anywhere in the error's chain, read from
  the error itself and so in any language and without an OS code too (`PregameModError::io`); a text with
  `(os error N)` or access denied, for an I/O error the API or the package put into words (the system or the game's
  files); and every failure no package raised: the working baseline (create, restore, set aside), staging, the type
  model, the commit and publication, a replaced `.kfc`.
- A second failure: no startup package loads, as before. The record's `error` is the first failure's.

The record (state.json "assets") gets two optional fields (the schema lists them; readers that do not know them are
unaffected):

```
"skipped": [{"id", "name", "version", "error"}, ...]   the failed package and its error on one line, then the packages
                                                     left out with it ("needs <id>, which failed in the pregame pass")
"retryError": "pregame phase failed: ..."            the second pass's error, when it failed too
```

A pass that ran without a package is recorded `applied` with the configuration's own fingerprint: the next start keeps
the data and the record while nothing changes, and switching the package off (or changing any input) runs the pass
again. Log lines (category `startup-assets`, level W; Kiln copies them into kiln.log as `[sf]` lines):
`ShroudForge: <name> (<id> <version>) failed in the pregame pass (<error>); running the pass once more without it`, then
`...; started the game without it, the other N mods loaded` or `ShroudForge: the pregame pass failed again without
<name> (<error>); the game starts without the mods of the pregame pass`. The in-game Modloader page shows the package
`failed`, the packages left out with it `blocked`, and the pass `partial`. Tests: `cargo xwin test -p shroudforge-api
-p shroudforge-modloader -p shroudforge-package -p shroudforge-modloader-ui --target x86_64-pc-windows-msvc` under Wine
(`kiln_retry_tests.rs` runs whole passes on a small archive pair with made-up packages; `name_failing_mod.rs` raises
I/O errors through a real Lua call).

## Packages the host has off (0.2.0-dev.31.12)

Kiln hosts this runtime for the player's mod profile. A package folder the player put into the mods folder himself is
his: Kiln never writes into it, switches it or moves it. So its own switch (`enabled` in its `extended.mod.json`) could
be on while the profile has the mod off, and ShroudForge ran it (a player's report under Kiln 0.2.0-dev.31.9).
The host can now name such packages before the startup pass:

```
shroudforge_host_skip_packages(const uint16_t* ids)   // mod.json ids (or folder names), one per line; kiln/abi/host_skip.h
```

Every manifest read in this process then has them switched off (`modules/modloader/kiln_host_skip.rs`, checked in
`read_manifest`): the startup asset pass, the DLL Manager's plan and the live runtime leave them out, and nothing on
disk changes. A package folder without mod.json (a DLL the DLL Manager loads by its `native-plugin.ini` or a
compatibility profile) is named by its folder name, and the DLL Manager plans none of its DLLs. The call is additive, refuses an invalid id as a whole, and returns false once
`shroudforge_prepare_startup` has begun, which fixes the list and logs one `[host-skip]` info line per package. A host
that never calls it, such as ShroudForge's own bootstrap, gets the behaviour of upstream unchanged. `kiln/build.sh`
fails when the DLL lacks the export; `kiln/check-contract.py` compares the definition with the header. Tests:
`cargo test -p shroudforge-package kiln_host_skip` (the manifest, the plan, the DLL plan, the sealed list) and
`cargo test -p shroudforge-modloader --lib kiln_host_skip` (the export).

## Restore-only: the clean copy back, nothing else (0.2.0-dev.32.25)

Kiln's "Play once: Without mods" starts the game with no mod. A player's such start ran on the game data that his last
modded start's pass had written, and the game crashed. The host now calls, instead of `shroudforge_prepare_startup`:

```
int32_t shroudforge_restore_clean(const uint16_t* game, char* reason, size_t reason_size)   // kiln/abi/restore_clean.h
```

It puts the clean pair (`<stem>.kfc.bak`, `<stem>.kfc_resources.bak`) back in one transaction, after removing the
record of the output that goes away, only when it can prove that the live pair is its last pass's output
(`asset_preparation/kiln_restore_clean.rs`; the proof is `prepared_stamp::proves_live_output`: the header's whole
SHA-256, the resource file's size, time and ends, both backups' size and time, Steam's build id), that pass completed
(`state.json` "assets" `applied`, of this target), no change of the game data is pending (no transaction folder), and
the clean copy passes the pass's own check (`check_working_baseline`, with Steam's manifest vouching for it). Anything
else is left as it is, with the reason: another writer's output, a pass that did not finish or failed, an interrupted
change (the next normal start's recovery finishes it), a clean copy the pass did not build over or that Steam's
manifest does not list. No pass on record, or game data that is the clean copy byte for byte, is nothing to do.
Nothing else runs: no settings or migrations, no updater or controller, no package scan, no record of a pass, and none
of the normal pass's recovery. The next start with mods runs the pass again (its record no longer holds). Answers: 1
restored, 0 nothing to do, -1 left as it is, -2 the restore did not complete. Kiln's first way (every package off and
the normal pass) was dropped after its review: the pass replaced another writer's output, rewrote the player's settings
in its migrations and started the config controller. `kiln/build.sh` fails when the DLL lacks the export;
`kiln/check-contract.py` compares the definition with the header. Tests:
`cargo test -p shroudforge-modloader --lib kiln_restore_clean` (8, through the export after a real pass: restored and
applied again at the next start, nothing to do, another writer's output, a pass that did not finish or failed, an
interrupted change, another clean copy, no updater or controller started, no settings rewritten; all 8 red against the
first way).

## Textures on every core, and blobs made earlier in the pass (0.2.0-dev.31.13)

**Block-compressed textures on several threads.** A texture-heavy startup pass spent nearly all its time in one
call: EMF Beastmaster's three packs spent 397 of their 401 s of Lua in BC7 encode on one core (about 6 minutes of a
first start). In a pregame pass `image.encode_texture` now cuts a BC1-BC7 texture into strips of whole block rows (at
least 64 blocks each) and encodes each strip with upstream's own `kfc::content::image::encode`; every block depends
only on its own 4x4 pixels, so the output is byte for byte the serial encode
(`modules/mod-runtime/lua/bindings/image/kiln_encode_in_strips.rs`).
- **Where:** `run_with_api` sets the thread count for a pregame pass only (the startup pass of
  `shroudforge_prepare_startup` and the `prepare` command) and puts it back when the pass ends; the in-game runtime
  keeps upstream's serial encode. It logs `Block-compressed textures are encoded on <n> thread(s)`.
- **How many:** the PC's threads, at most 16. `KILN_SF_ENCODE_THREADS=<n>` overrides it (1 = the serial encode; a
  count is used as it is, at most 64).
- **The Windows loader lock:** the pass runs on SF's bootstrap worker (its entry gate) or on the game's main thread in
  Kiln's early step, both outside DllMain. A thread created while some thread holds the loader lock only starts once
  it is free, so the calling thread takes strips from the same counter as its helpers and waits only for strips a
  helper has begun: with no helper running it encodes the whole texture itself. While a helper of an earlier texture
  has not started, no new helpers are made.

**A blob made earlier in the pass.** `game.assets.get_content` answered only blobs listed in the game's own header.
EML (and kiln-eml) also answer blobs created earlier in the same pass. The beasts pack writes the English text table
back as a new blob, the wilds pack's harness script reads it, and under ShroudForge it got nil: the Llama Harness,
Camel Saddle and Mule Harness were not added. It now asks the pass's new contents first (`AppState::has_content`).
`get_all_contents` still lists the header only, as in EML.

Tests: `cargo test -p shroudforge-api --lib kiln_encode` (every BC format against the serial bytes, uneven strips,
helpers that never start, the thread count and its env value) and `cargo test -p shroudforge-modloader --lib
kiln_same_pass` (whole passes: package A creates a blob and B reads it; a texture the pass encodes on several threads
is the serial encode).

## The pass's change journal for Kiln's registry (0.2.0-dev.32)

Kiln names each package of the pregame pass on the registry fields it changed (Kiln's Conflicts view and
`kiln/state/registry.json`), and replays an opted-in package's recorded effect after a game update when its Lua no longer
runs (Kiln's effect replay). Both need to know which package changed what; ShroudForge's own records say only which
packages ran. `modules/mod-runtime/startup/kiln_change_journal.rs` keeps that record, never a value:
- after each package's entrypoint (`lua/mod_runner.rs`) every resource the pass edited so far is encoded as the commit
  encodes it (`ResourceInfo::apply`, no Lua runs) and compared with what it held before that entrypoint (its archive bytes
  the first time); only one whose bytes differ is decoded and walked member by member, and the package is named on the
  members that differ, at their published places (`maxStackSize`, `recipes[37].craftingDuration`, `recipes[]` for a list's
  membership); a list whose length changed is aligned by its unchanged ends, and earlier packages' paths move with it;
- creations (`session/asset_resources.rs` `add_resource_as`: explicit GUID or drawn) and contents (`create_content`) are
  noted per package, in order;
- past 3 s of encoding and comparing in one pass (`BUDGET`, `ChangeJournal::end_with`) it stops between two resources,
  also inside a package (KR-MYH9; before, only after a whole package: 31 s in one player's first start): that
  package and the later ones say `truncated`, and whole resources go to `unattributed`. At the pass's end only what an
  earlier package is named on is encoded again, for at most 3 s more, to leave out what still holds what it left; if
  `unattributed` overflows 4096 entries and drops an earlier package's resource, that earlier package is marked
  `truncated` too;
- the loader (`entrypoints/loader/asset_preparation/apply_asset_mods.rs`) removes `<stem>.kfc.change-journal.json` with
  the record of the pass before a pass changes the game files, and writes it after a pass succeeded, beside
  `<stem>.kfc.prepared.json`: Kiln's change journal format 2 (Kiln's `schema/sfi/eml-journal/eml-journal-2.schema.json`,
  dialect `shroudforge`, writer `shroudforge`), bound to the SHA-256 of the `<stem>.kfc` it published, with the packages
  the retry ran without as `notApplied`. A start that skips the unchanged pass keeps it;
- each package, run or not applied, carries the digest of its files as `contentSha256` (`package_digest`: the files the
  pass fingerprint hashes, no dot-entry and no `*.log`, framed as Kiln's package digests under the name
  `kiln.shroudforge.package-files.v1`), so Kiln's effect replay matches a recorded effect by id, version and files. It is
  computed only when a pass runs.
Nothing the pass writes changes. Tests: `cargo test -p shroudforge-api --lib kiln_change_journal` (the compare, the
paths, a pass's record from snapshots, the budget, the file) and `cargo test -p shroudforge-modloader --lib
the_pass_writes_its_change_journal` (a whole pass with a failing package, an unchanged start, a fixed one).

## A reused pass leaves its exports as a pass of that start would (0.2.0-dev.32.1)

A start skips an unchanged startup pass (since 0.2.0-dev.29.16; `modules/game-files/record_prepared_game_files.rs`,
`<stem>.kfc.prepared.json`), and while exports are on its record holds what the pass used in the export folder (since
0.2.0-dev.31.12). Upstream runs the pass at every start, so the files it exports are always written in the game's own
launch, and a native DLL may rely on that. Unified EML Tweaks' `ut_native.dll` (2.1.2, Canarious) does: it takes
`unified-tweaks/pickaxe-fade.txt` and `unified-tweaks/user-settings.json` only when their last-write time is not older
than its process (`GetFileAttributesExA`'s `ftLastWriteTime` against `GetProcessTimes`' creation time, `CompareFileTime`
below zero), so on every start that reused the pass it logged "pickaxe-fade.txt is from an earlier launch (the script did
not write it this time); fade left as the game has it" and read its settings from `extended.mod.json` ("the script's copy
of this launch was not found"). Its `loot-sync.txt` is checked by its content (the `L` line), not by its time.
- **What the pass wrote.** The export API notes what each call that succeeded did to a file's last-write time
  (`lua/bindings/io/manage_exports.rs` `note_written`; `ExportTouches::wrote`, `copied`, `renamed`, `deleted`):
  `io.export` wrote it; a copy has its source's time (Windows' CopyFile keeps it), so it is the pass's when the source
  is; a renamed file keeps its own; a deleted file is gone. The record names the files the pass wrote and left
  (`exports.written`, sorted). The scheme stays `kiln-sf-prepared 3`: kiln-eml's proof of hosted output reads only
  `files`, `target` and `build`.
- **A start that skips the pass** (`prepared_stamp::reuse`, called by `already_applied`) checks the record as before
  (each file's size and SHA-256; over 16 MiB its size, time and ends), then gives each of those files the start's time
  as its last-write time. What the pass only read or looked for, and everything else in the export folder, keeps its
  time, and no content changes. A file over 16 MiB takes the new time in the record too, so the next start reuses the
  pass again. Only the time is set (`for_time`: Windows opens the file with `FILE_WRITE_ATTRIBUTES` alone, Unix for
  reading), so a read-only file, or one another program holds open, takes it too: the pass would fail to write a
  read-only export, and its package with it, on every start. A file that still cannot take the time (denied by its
  permissions) means the pass runs, as a changed one does. The log says
  `Startup asset pass reused; the export files it wrote are marked as written in this start files=<n> first=<names>`.
- **A record from before** (no `exports.written`) runs the pass once when its pass used a path of the export folder
  ("the record does not say which export files its pass wrote"); one whose pass used none still holds.

Tests: `cargo test -p shroudforge-game-assets --lib prepared_stamp` (the record names what the pass wrote; a reused
pass gives those files the start's time, and only those, over two starts; the contents are checked first; copies,
renames and deletes; a record without the list; a file over 16 MiB; a read-only file takes the time) and
`cargo test -p shroudforge-modloader --lib kiln_exports_reuse` (whole passes: Unified EML Tweaks' shape over two
reused starts; every export call's effect in the record).

## What the preparation fingerprint reads (0.2.0-dev.32.1)

A start runs the pass again when a pregame package's files changed: upstream's fingerprint
(`modules/modloader/calculate_preparation_fingerprint.rs`) hashes each enabled pregame package's manifest and every file
in its folder by path and content. A package's own settings file, such as XHL Workshop Speed's `config.txt` that its Lua
reads at load, is one of them: an edit in the game folder's package runs the pass at the next start. Left out are
dot-entries (a `.`-file, or anything under a `.`-folder, such as Kiln's `.kiln-library.json`) and `*.log` files (native
DLLs write logs into their package folder after the pass). That is a known gap: a package that reads one of those at load
is not prepared again when only that file changed; such a file needs another name. Test (a guard; upstream's code is
unchanged): `cargo test -p shroudforge-package --lib a_packages_config_txt_is_an_input_of_the_preparation_fingerprint`.

## One mod's native crash ends one mod, and a stopped update says why (0.2.0-dev.33.18)

KR-4HAR: on Kiln 33.17 the host's mods loop stopped at about turn 582 with "ShroudForge's runtime update failed", and
ShroudForge's log said nothing. Two silent paths end an update that way. A Rust panic inside the update is caught by
`shroudforge_update` (`modules/entrypoints/loader/embedded.rs`), which returned false without a word. A fault in native
code reached only the host's guard, and one silent source of it was a mod's own DLL: a Lua mod calls its native functions
(`modules/mod-runtime/native_bridge/call_mod_function.rs`) directly, on the update's thread.

- A mod's native function, and its DLL's `ShroudforgeModNativeInit`, run under a structured exception guard
  (`native_bridge/kiln_guarded_call.c`, built for Windows targets by `modules/mod-runtime/build.rs`). A fault in the mod's
  own code ends that call with an error naming the function, the exception and the DLL with its offset. That mod's
  native functions are off for the rest of the session, and one error line under the mod's id says so
  (`kiln_guard_native_call.rs`; for a fault in the init, the DLL Manager's line about the DLL says it).
  `shroudforge.native.call` returns nil and that error, as for any native call that failed: the mod's Lua code runs on,
  its later native calls return the same error and `shroudforge.native.functions()` lists none. The other mods run on.
- The guard takes only an exception raised in the mod's own code: its DLL, or what that called outside ShroudForge (the
  C runtime, Windows, the game). Its filter walks the stack from the fault up to the guard; a frame in ShroudForge's own
  module on the way (a host function the DLL called: log, push, fail, the camera read) means ShroudForge's state is
  unknown, so the exception goes on to the host's guard and the update stops, as before. So do a stack overflow, a
  corrupt heap, a fail-fast and exceptions that are neither errors nor warnings. This does not limit what native code
  may do; it keeps one mod's crash from stopping the others.
- The update names its steps (`modules/mod-runtime/kiln_update_step.rs`: "native DLL loads", "network health", "remote
  UI", "configuration refresh", "status publication", "network transport", "UI actions", "mod <id>: on_update", "loaded
  resource indexes", ...). A panic hook (installed once by `shroudforge_create`, it chains the previous hook) keeps the
  panic's message and location for the thread. When `shroudforge_update` catches a panic, it writes one error line,
  `[runtime] Runtime update stopped on a Rust panic in <step>: <message> at <file:line:column>`, then returns false.
- `shroudforge_kiln_update_step` (`kiln/abi/update_step.h`, optional) gives the host the step after a failed turn, so the
  host's own line can say where a fault it caught happened (kiln-shroudforge `update_failure.h`).

Tests: `cargo test -p shroudforge-api --lib kiln_update_step` and `kiln_guard_native_call` (host); `cargo xwin test -p
shroudforge-api --lib native_bridge` under Wine (`a_fault_in_a_native_function_ends_the_call_and_turns_that_mods_functions_off`,
`a_fault_in_shroudforges_own_code_goes_on_to_the_hosts_guard`, `a_fault_in_a_dlls_init_turns_that_mods_functions_off`,
`the_guard_takes_errors_and_warnings_but_not_a_stack_overflow_a_corrupt_heap_or_a_fail_fast`).

## The native runtime's guards (`kiln/abi/guard_fault.h`, 0.2.0-dev.33.34)

`kfc-runtime.dll` reads the game's memory and calls its functions under `__try`; a fault there answers "no" and the
runtime goes on. clang-cl covers only the calls in a `__try`, so every guarded body here is a call
(`modules/game-runtime/native/guarded_access.h`), and `kiln/check-guards.py` stops `kiln/build.sh` when a guard is not in
the built DLL. Each guard's first fault is noted and handed to the host by `KfcRuntimeNextGuardFault` (optional export;
Kiln asks after every turn of the mods loop and writes one line per guard into `kiln.log`). Test:
`cmake --build <dir> --target kfc-runtime-test-guards`, then `bin/kfc-runtime-test-guards.exe` under Wine.

## Pre-start asset pass and pass progress (`kiln/abi/prepare_ahead.h`)

A host can run the start's ShroudForge startup asset pass outside the game (before the game starts, e.g. from Kiln's
background `cook_ahead` worker via `kiln-prepass.exe`) and observe live per-mod progress (`stage`, `mod_id`, `mod_name`,
`n` of `m`) during both pre-start and normal startup passes:

```
int32_t shroudforge_prepare_ahead(const uint16_t* game, const char* target,
                                  shroudforge_pass_progress_fn progress, shroudforge_pass_cancel_fn cancel,
                                  void* user, char* reason, size_t reason_size);
void shroudforge_set_pass_progress(shroudforge_pass_progress_fn progress, void* user);
```

- `shroudforge_prepare_ahead` runs the exact same startup pass path as `run_startup` (`phase = "startup"`, working
  baseline check, retry-without-failed-mod, prepared stamp, change journal) for an explicit target (`"enshrouded"` or
  `"enshrouded_server"`), so its `.kfc` and `.kfc_resources` output is byte-for-byte identical to a start-time pass and
  reused on the next game start.
- It refuses to run if either `enshrouded.exe` or `enshrouded_server.exe` is running in the folder, acquires the update
  queue mutex (Windows) and startup asset lock, only reads the settings file (the game's own start converts and writes
  it), never starts standalone `shroudforge-updater.exe` or its controller, checks cooperative cancellation (including a newly started game process)
  before each mod and right before `commit_assets()`, and recovers via `recover_failed_startup_for` on error or panic.
- Return codes: `1` applied, `0` already applied / nothing to do, `2` canceled cleanly, `-1` busy, `-2` failed
  (`reason`). `kiln/build.sh` checks both exports; `kiln/check-contract.py` checks their Rust signatures against
  `kiln/abi/prepare_ahead.h`.
- Tests: `cargo test -p shroudforge-modloader --lib kiln_prepare_ahead_tests` (host and Wine).

## A settings file another ShroudForge wrote

Upstream checks `shroudforge/config/modloader-config.json` against this release's schema at every read and fails on a
key it does not know. A player who tried ShroudForge's 1.9.0 test build and came back had `general.discordRichPresence`
in the file, every start failed ("Additional properties are not allowed"), and no ShroudForge or EML mod loaded.

A settings file never stops the mods now (`modules/loader-config/kiln_lenient_settings.rs`):

- Keys this release does not know are ignored, at any depth. A value it cannot take (wrong type, unknown choice, out
  of range, a shortcut it cannot read) counts as not set: the default.
- The file keeps them. A write (`update_loader`) changes in the file only what this release changed, also in a list, and
  a storage folder written relative to the game folder stays so: 1.9.0 requires that of its client setups' `paths.mods`.
- A file that is no JSON object counts as absent, and is copied to `modloader-config.json.broken` before it is replaced
  (`.broken-<seconds>` when another copy has that name). A byte order mark is no damage, here and in a mod's `mod.json`,
  `extended.mod.json`, locale files and Lua sources.
- A file that cannot be written (read-only) is used as it is, with a warning.
- The game's start logs one warning with the running release and the ignored keys, once per release and set of keys
  (`shroudforge/config/.kiln-settings-ignored`). The pass before the start (`shroudforge_prepare_ahead`) leaves both the
  file and that line to it, since Kiln's log shows ShroudForge's only from the game's start on.

Still an error: a settings file that cannot be read at all (no permission), whose settings must not be replaced by
defaults; `state.json` that is no JSON; `config/compatibility/rules.json` that is no valid rule file.

The Modloader window Kiln opens is the player's own `shroudforge.exe` (upstream's build), and an installed ShroudForge
driven by Kiln runs upstream's runtime: neither has this. What else 1.9.0 writes into `shroudforge/` reads here as
it is: `state.json` has the same schema, `extended.mod.json` (switches and settings) too.

## Merging upstream

```
kiln/sync-upstream.sh 1.8.0 --scratch     # trial run in an isolated worktree (retained): conflicts, build, tests
kiln/sync-upstream.sh 1.8.0               # for real, on the kiln branch (uncommitted merge: review, then commit)
```
Resolve conflicts on upstream's side unless the file is in `UPSTREAM-PATCHES.md`. Then bump Kiln's submodule
`third_party/shroudforge` to the new commit.

Trial on 2026-11-07: merging `upstream/1.8.0` into `kiln` (1.7.9) went through with no conflicts, 205 files changed.
The four runtime exports, `KFC_RUNTIME_ABI_VERSION` 12, the kfc-parser submodule and `build_windows_app_icon.rs` are
unchanged in 1.8.0. `kiln` stays on 1.7.9 until the user asks for 1.8.

1.8.5 (Kiln 0.2.0-dev.33.18): `v1.8.5-build.49872768295` (`c914d54f`, upstream's latest release; `1.8.6` and `1.9.0`
had only dev builds) merged into `kiln` at `b201e058`. The only conflicts were three profiles
(`server/27054986.json`, `client/27093864.json`, `server/27094742.json`): every value equal, upstream's notes taken; all
profiles are now upstream's byte for byte, Kiln's 27054986 port among them (upstream 1.8.4 took its values). The
kfc-parser pin moved to `d9341220` (only the dbghelp proxy and `mod-loader-bridge`, the Updater's, neither linked into
Kiln's DLLs). The runtime ABI (12), the four bootstrap exports and the helper arguments are unchanged; 1.8.5 adds
`DirectInputChain::Install` to its own bootstrap only, and looks for the DirectInput chain host
(`ShroudforgeSetDinput8Provider`) in the game folder's `dbghelp.dll` instead of `dinput8.dll` (Kiln's `dinput8.dll`
never exported it, so DirectInput-mode native DLLs of ShroudForge packages did not load under Kiln before either).

## Licences

ShroudForge is MIT. `shroudforge-runtime.dll` statically links kfc-parser (Brabb3l, GPL-3.0, a submodule), so that DLL
is distributed under the GPL-3.0. Kiln ships it as a separate component with `LICENSES/`, `NOTICE.txt`, `SOURCE.txt`
and, in each Kiln release, `shroudforge-kiln-<commit>-src.tar.gz` (this tree with its submodules). Files in `kiln/` are
MIT.

Builds require a clean tree and validate initialized submodules against their gitlinks without updating any checkout.
`KILN_SF_ALLOW_DIRTY=1` permits an explicitly marked development build; sync uses it for its uncommitted merge. Release exports carry
`KILN-SOURCE-COMMIT`, `KILN-SOURCE-EPOCH` and `KILN-SOURCE-SUBMODULES.json` from Kiln's recursive source exporter;
no Git repository is needed to build them. UI assets are rebuilt, paths remapped, and staged mtimes normalized.
`sync-upstream.sh` requires a clean `kiln` branch and the official upstream remote, merges the fetched commit directly,
and checks the exact ABI/signatures. Scratch worktrees are retained for review, including conflicts; no force removal,
branch deletion, commit or push is performed by the script.
