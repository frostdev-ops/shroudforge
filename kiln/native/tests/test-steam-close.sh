#!/usr/bin/env bash
# Kiln layer (MIT): the game closes Steam while ShroudForge runs: no Steam call may be inside Steam then or start after
# it (modules/transport/native/steam_close.h). Cross build with clang-cl against cargo-xwin's SDK, run under Wine; the
# stand-in steam_api64.dll is the only Steam there is.
#   kiln/native/tests/test-steam-close.sh [OUT]     OUT default ${KILN_OUT:-kiln/out}/tests
# STEAM_NETWORK=<absolute file> tests another version of modules/transport/native/steam_network.cpp.
# KFC_RUNTIME_DLL=<file> also starts that build of the runtime (steam-close/runtime_start_test.cpp).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=$(mkdir -p "${1:-${KILN_OUT:-$root/kiln/out}/tests}" && cd "${1:-${KILN_OUT:-$root/kiln/out}/tests}" && pwd)/steam-close
cmake -S "$here/steam-close" -B "$out" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$root/kiln/cmake/clang-cl-xwin.cmake" \
  -DCMAKE_BUILD_TYPE=Release -DSTEAM_NETWORK="${STEAM_NETWORK:-$root/modules/transport/native/steam_network.cpp}" \
  -Wno-dev >/dev/null
cmake --build "$out" > "$out/build.log" || { tail -n 40 "$out/build.log"; exit 1; }

export WINEPREFIX=$out/wineprefix WINEDEBUG=-all WINEDLLOVERRIDES="mscoree=;mshtml=;winedbg.exe=d"
# no window may reach a desktop: an unset WAYLAND_DISPLAY means the desktop's wayland-0
unset DISPLAY; export WAYLAND_DISPLAY=kiln-no-display
[[ -f $WINEPREFIX/system.reg ]] || timeout 300 wine wineboot -i >/dev/null 2>&1
trap 'wineserver -k >/dev/null 2>&1 || true' EXIT

result=0
# the runtime takes its role from the exe's name: the test program under both
for role in enshrouded_server enshrouded; do
  dir=$out/run/$role
  mkdir -p "$dir/logs"
  cp "$out/bin/steam-close-test.exe" "$dir/$role.exe"
  cp "$out/bin/steam_api64.dll" "$dir/"
  # one player the server's log knows as authenticated: the session callback and the health probe have a peer
  printf '%s\n' "[online] Added peer 1 (steamid:76561190000000001)" \
    "Client '76561190000000001' authenticated by steam" > "$dir/logs/enshrouded_server.log"
  timeout 120 wine "$dir/$role.exe" || result=1
done
timeout 120 wine "$out/run/enshrouded_server/enshrouded_server.exe" stuck || result=1
timeout 120 wine "$out/run/enshrouded_server/enshrouded_server.exe" log || result=1
cp "$out/bin/no-import-test.exe" "$out/run/enshrouded_server/enshrouded_server.exe"
timeout 120 wine "$out/run/enshrouded_server/enshrouded_server.exe" || result=1
if [[ -n ${KFC_RUNTIME_DLL:-} ]]; then
  dir=$out/run/runtime-start
  mkdir -p "$dir"
  cp "$out/bin/runtime-start-test.exe" "$dir/enshrouded_server.exe"
  cp "$out/bin/steam_api64.dll" "$dir/"
  cp "$KFC_RUNTIME_DLL" "$dir/kfc-runtime.dll"
  timeout 120 wine "$dir/enshrouded_server.exe" kfc-runtime.dll || result=1
fi
exit "$result"
