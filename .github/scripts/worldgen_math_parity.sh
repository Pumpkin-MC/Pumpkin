#!/usr/bin/env bash
# Checks that include/pumpkin_worldgen_math.h gives the same bits as pumpkin-worldgen-math,
# natively and as a freestanding wasm32 module built without a sysroot.
# Needs gcc, g++, clang, wasm-ld and node.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
include="$root/crates/pumpkin-worldgen-api/include"
driver="$root/crates/pumpkin-worldgen-api/tests/header_parity"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

cargo run --locked --quiet -p pumpkin-worldgen-math --example header_parity > "$out/rust.txt"

check() {
    local name="$1"
    if ! diff -q "$out/rust.txt" "$out/$name.txt" > /dev/null; then
        echo "::error::$name output differs from pumpkin-worldgen-math"
        diff "$out/rust.txt" "$out/$name.txt" > "$out/$name.diff" || true
        head -n 20 "$out/$name.diff"
        exit 1
    fi
    echo "$name: identical ($(wc -l < "$out/rust.txt") lines)"
}

strict=(-std=c99 -pedantic -Wall -Wextra -Wconversion -Werror -O2 -I "$include")

gcc "${strict[@]}" -ffp-contract=off -fsanitize=undefined,address -fno-sanitize-recover=all \
    "$driver/parity.c" -o "$out/gcc" -lm
"$out/gcc" > "$out/gcc.txt"
check gcc

# No -ffp-contract flag: the header's per-function pragma has to keep clang from fusing into FMA.
clang -std=gnu99 -Wall -Wextra -Werror -O2 -march=native -I "$include" \
    "$driver/parity.c" -o "$out/clang" -lm
"$out/clang" > "$out/clang.txt"
check clang

# Also verify including the header does not clobber a caller's file-scope FP_CONTRACT OFF.
clang -std=gnu99 -Wall -Wextra -Werror -O2 -march=native -DPUMPKIN_TEST_PRE_NO_FMA -I "$include" \
    "$driver/parity.c" -o "$out/clang_pre" -lm
"$out/clang_pre" > "$out/clang_pre.txt"
check clang_pre

g++ -std=c++11 -Wall -Wextra -Werror -fsyntax-only -x c++ -I "$include" "$driver/parity.c"

clang "${strict[@]}" --target=wasm32 -nostdlib -Wl,--no-entry \
    "$driver/parity.c" -o "$out/parity.wasm"
node "$driver/run.mjs" "$out/parity.wasm" > "$out/wasm.txt"
check wasm

cargo test --locked -p pumpkin-worldgen-math --no-default-features --features libm
