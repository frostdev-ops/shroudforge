#!/usr/bin/env bash
# Kiln layer (MIT): host test of the host's own code changes (code-inventory/kiln_host_code.h) and of upstream's
# executable-file check reading through them (code-inventory/original_file_policy.h), with ASan/UBSan. Portable headers
# and the pinned Zydis source (no downloads), no Windows calls and no game:
#   ZYDIS_SOURCE_DIR=<zydis checkout with dependencies/zycore> kiln/native/tests/test-host-code.sh [OUT]
# OUT default kiln/out/tests. The Windows half (the real resolver against an exe and its file): kfc-runtime-test-host-code.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=${1:-$root/kiln/out/tests}
mkdir -p "$out"
zydis=${ZYDIS_SOURCE_DIR:?set ZYDIS_SOURCE_DIR to the local pinned Zydis source (no downloads)}
test -f "$zydis/dependencies/zycore/CMakeLists.txt"
cxx=${CXX:-$(command -v clang++ || command -v g++)}
cc=${CC:-$(command -v clang || command -v gcc)}
flags="-O1 -g -fsanitize=address,undefined -fno-sanitize-recover=undefined"
cmake -S "$zydis" -B "$out/host-code-zydis" -DZYDIS_BUILD_TOOLS=OFF -DZYDIS_BUILD_EXAMPLES=OFF -DZYDIS_BUILD_DOXYGEN=OFF \
  -DZYDIS_BUILD_TESTS=OFF -DZYDIS_FEATURE_ENCODER=OFF -DZYDIS_BUILD_SHARED_LIB=OFF -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_C_COMPILER="$cc" -DCMAKE_C_FLAGS="$flags" -Wno-dev >/dev/null 2>&1
cmake --build "$out/host-code-zydis" --parallel 4 >/dev/null
native=$root/modules/game-runtime/native
"$cxx" -std=c++20 $flags -Wall -Wextra -Werror -pthread -DZYDIS_STATIC_BUILD -DZYCORE_STATIC_BUILD \
  -I"$native" -isystem "$zydis/include" -isystem "$out/host-code-zydis" -isystem "$zydis/dependencies/zycore/include" \
  -isystem "$out/host-code-zydis/zycore" -o "$out/host_code_test" "$here/host_code_test.cpp" \
  "$out/host-code-zydis/libZydis.a" "$out/host-code-zydis/zycore/libZycore.a"
"$out/host_code_test"
