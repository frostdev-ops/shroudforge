# Profile selection on a game build without a profile (Kiln's sf-guard)

Date: 2026-12-01. Fork branch `kiln-dev32.8-sf-guard` on `61a62f98` (Kiln 0.2.0-dev.32.8). Static source reading,
host tests and clang-cl builds only: no game, no server and no Wine run.

## Report

Kiln 0.2.0-dev.32.6 pinned this fork at `59d12b5e`, which had a profile for client build 27054636 but not for the
client hotfix 27063612 released the same day. Every 27063612 client hung at start: the game drew 3 frames in 20 s and
never left `InitializeApplication_Step2`. The player's log had the installed profile catalog scan with
`caller=resource-profile-selection` and discovery's `exact-baseline-executable-not-cached` every 2 s.

## Cause

| Where | What |
| --- | --- |
| `host/manage_runtime_lifecycle.cpp` `KfcRuntimeTick` | `if (!ResourceRuntime::ProfileLoaded() && now >= next) { next = now + 2000; ResourceRuntime::Initialize(); }`, added by upstream `84e965fc` (1.7.8, "improve dynamic discovery") |
| `loaded-resources/initialize_resource_access.cpp` `Initialize` | under `state_mutex`: `ReadInstalledProfiles(..., "resource-profile-selection")` |
| `profiles/read_installed_profiles.cpp` | parses every profile file, then `GameProfileDiscovery::Prepare` |
| `game-profile-discovery/discover_game_profile.cpp` `Prepare` | `Detail::ReadImage(executable)`: the whole exe read and SHA-256 (35 MB for client 27063612), baseline inventory, `write_diagnostics_report`, ~25 log lines through the runtime's log sink |

Why the retry exists (`modules/game-profile-discovery/README.md`, same commit): "The initial profile read occurs before
the game entrypoint, when engine registries may not exist yet. The resource runtime retries the live proof from its
normal update loop every two seconds until a profile is loaded." That is the one case where a later attempt can
succeed: discovery returns state `unresolved` with reason `image-equivalence-not-established` (the static rebase left
fields unresolved and the live layout proof failed). Every other result is decided by the catalog and the exe alone:

| Discovery result | Can a later attempt in the same session differ? |
| --- | --- |
| `unresolved` / `image-equivalence-not-established` | yes: the live layout proof reads engine registries that appear after the entry point |
| `unresolved` / `exact-baseline-executable-not-cached`, `no-normal-same-target-kfc-baseline`, `latest-normal-baseline-ambiguous`, `automatic-execution-profile-approval-not-supported`, `baseline-resource-read-contract-unavailable`, `normal-exact-profile-ambiguous` | only if the catalog or cache changes |
| `baseline-cached` (an exact normal profile exists), `disabled`, `error`, `failed`, `image-identity-unavailable` | only if the catalog or configuration changes |

The start path also ran discovery twice for one exe: `EcsRuntime::Initialize` -> `EnshroudedClient::Load`
(`caller=game-profile-selection`), then `ResourceRuntime::Initialize` (`caller=resource-profile-selection`).

## Change

1. `runtime: one profile discovery per start for the same image (sf-guard)`: `profiles/installed_profiles_memo.h`.
   `ReadInstalledProfiles` keeps its last read for the same process path, target and complete image identity while the
   catalog's identity is unchanged: the loader configuration and every file a read parses (`*.json`, outside
   `mod-profiles`, no `beta_` file name) by relative path, size and last-write time. Discovery's own `beta_` output
   never changes it. `fresh_discovery` reads again. Reads without a complete image identity are never kept.
2. `runtime: resource profile retry only when the result can change (sf-guard)`:
   `loaded-resources/resource_profile_retry.h`, `ResourceRuntime::Tick`. `final` results look at the catalog's identity
   every 2 s and select again only when it changed (at most 3 times per session). `live-proof` results are retried with
   a fresh discovery after 2, 4, 8, 16, 32, 60, 60 ... s, at most 10 times, then `exhausted`. `Status()` of an unloaded
   resource runtime adds `reason`, `final` and `retry` {`state`, `liveProofAttempts`, `catalogSelections`}. A selection
   that throws is recorded as final before the exception goes on; one never recorded selects at most every 2 s.

Other per-tick and per-start paths read for the same pattern, none repeats discovery or reads the exe per tick:
`EcsRuntime::Tick` (memory reads; component registry at most once a second; ECS owners need a loaded resource
profile), `NativeMainMenu::Initialize` (image sections once) and `Tick` (game flow state), the voxel writer's
`PrepareWriter` (at most once a second on its own thread, 30 s after a failure; skipped with a host writer), the glider
patch (once, after a profile loaded), `EnshroudedClient::Load` (one exe hash per `KfcRuntimeInitialize`).

## Checks

| Check | Result |
| --- | --- |
| `kiln/native/tests/profile_retry_test.cpp` with both headers stubbed to upstream's behaviour (red) | "no profile, 10 minutes of ticks: 300 selection(s) after the start, 302 discovery run(s) in all"; "incomplete static rebase, 60 minutes of ticks: 1799 live proof retries"; 37 of 50 checks failed |
| `kiln/native/tests/test-profile-retry.sh`, clang++ and g++, ASan/UBSan (green) | "0 selection(s) after the start, 1 discovery run(s) in all, 299 catalog look(s)"; "10 live proof retries"; 54 checks, 0 failed |
| clang-cl (`kiln/native`, Release): `kfc-runtime`, `kfc-runtime-test-resource`, `kfc-runtime-test-game-profile-discovery`, `kfc-runtime-test-engine-hooks`, `kfc-runtime-test-profile-retry` | built; warnings identical to `61a62f98` (41, none in a touched file) |
| Windows fixtures (`kfc-runtime-test-resource`, `kfc-runtime-test-game-profile-discovery`) | built, not run here (no Windows runner for this fork's native tests in this lane) |

Not established: behaviour in a running game or server. The fix removes the repeated discovery; it does not by itself
show which lock or resource the game's own thread waited on in the reported hang.
