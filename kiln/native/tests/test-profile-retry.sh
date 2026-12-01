#!/usr/bin/env bash
# Kiln layer (MIT): host test of how often the native runtime selects a profile for one game image (sf-guard), with
# ASan/UBSan. Portable headers only, no Windows calls and no game:
#   kiln/native/tests/test-profile-retry.sh [OUT]       OUT default kiln/out/tests
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=${1:-$root/kiln/out/tests}
mkdir -p "$out"
cxx=${CXX:-$(command -v clang++ || command -v g++)}
native=$root/modules/game-runtime/native
"$cxx" -std=c++20 -O1 -g -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=undefined \
  -I"$native" -isystem "$native/json/single_include" -o "$out/profile_retry_test" "$here/profile_retry_test.cpp"
"$out/profile_retry_test"
# Compile the real selection implementation with host stand-ins for Windows and engine memory only.
"$cxx" -std=c++20 -O1 -g -Wall -Wextra -Werror -pthread -fsanitize=address,undefined -fno-sanitize-recover=undefined \
  -I"$here/resource-selection-host" -I"$native" -isystem "$native/json/single_include" \
  -o "$out/resource_selection_test" "$here/resource_selection_test.cpp" \
  "$native/loaded-resources/initialize_resource_access.cpp" "$native/loaded-resources/select_resource_profile.cpp"
"$out/resource_selection_test"
