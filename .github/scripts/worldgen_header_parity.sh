#!/usr/bin/env bash
# Checks that the worldgen C headers give the same bits as their Rust crates, natively and as a
# freestanding wasm32 module built without a sysroot:
#   pumpkin_worldgen_math.h against pumpkin-worldgen-math,
#   pumpkin_worldgen_helpers.h against pumpkin-worldgen-api's helpers.
# Needs gcc, g++, clang, wasm-ld and node.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
include="$root/crates/pumpkin-worldgen-api/include"
driver="$root/crates/pumpkin-worldgen-api/tests/header_parity"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

strict=(-std=c99 -pedantic -Wall -Wextra -Wconversion -Werror -O2 -I "$include")

# parity <name> <crate> <example> <driver.c>
parity() {
    local name="$1" crate="$2" example="$3" source="$driver/$4"
    local dir="$out/$name"
    mkdir -p "$dir"

    cargo run --locked --quiet -p "$crate" --example "$example" > "$dir/rust.txt"

    check() {
        local build="$1"
        if ! diff -q "$dir/rust.txt" "$dir/$build.txt" > /dev/null; then
            echo "::error::$name $build output differs from $crate"
            diff "$dir/rust.txt" "$dir/$build.txt" > "$dir/$build.diff" || true
            head -n 20 "$dir/$build.diff"
            exit 1
        fi
        echo "$name $build: identical ($(wc -l < "$dir/rust.txt") lines)"
    }

    gcc "${strict[@]}" -ffp-contract=off -fsanitize=undefined,address -fno-sanitize-recover=all \
        "$source" -o "$dir/gcc" -lm
    "$dir/gcc" > "$dir/gcc.txt"
    check gcc

    # No -ffp-contract flag: the header's pragma has to keep clang from fusing into FMA.
    clang -std=gnu99 -Wall -Wextra -Werror -O2 -march=native -I "$include" \
        "$source" -o "$dir/clang" -lm
    "$dir/clang" > "$dir/clang.txt"
    check clang

    g++ -std=c++11 -Wall -Wextra -Werror -fsyntax-only -x c++ -I "$include" "$source"

    clang "${strict[@]}" --target=wasm32 -nostdlib -Wl,--no-entry \
        "$source" -o "$dir/parity.wasm"
    node "$driver/run.mjs" "$dir/parity.wasm" > "$dir/wasm.txt"
    check wasm
}

parity math pumpkin-worldgen-math header_parity parity.c
parity helpers pumpkin-worldgen-api helpers_header_parity helpers_parity.c

# The helpers that call the host run natively against an in-memory chunk.
gcc "${strict[@]}" -ffp-contract=off -fsanitize=undefined,address -fno-sanitize-recover=all \
    "$driver/chunk_helpers.c" -o "$out/chunk_helpers" -lm
"$out/chunk_helpers"

cargo test --locked -p pumpkin-worldgen-math --no-default-features --features libm
