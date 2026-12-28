#!/usr/bin/env bash
# Makes LAB/Pumpkin: the pinned upstream engine with every patch, in the order of build-content-host.sh.
# bash motor.sh LAB. It downloads the upstream commit and the Java translator from GitHub when they are missing.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P); compat=$(cd "$here/../.." && pwd -P); repo=$(git -C "$here" rev-parse --show-toplevel)
build=$compat/tools/build-content-host.sh; patches=$compat/docs/hybrid/experiments; engine=${1:?LAB}/Pumpkin
[[ ! -e $engine ]] || { echo "ya existe $engine"; exit 1; }
upstream=$(sed -n 's/^upstream=//p' "$build"); translator=$(sed -n 's/^multiversion=//p' "$build")
git -C "$repo" cat-file -e "$upstream^{commit}" 2>/dev/null ||
  git -C "$repo" fetch --no-tags --no-write-fetch-head https://github.com/Pumpkin-MC/Pumpkin.git "$upstream"
mkdir -p "$engine"; git -C "$repo" archive "$upstream" | tar -x -C "$engine"
git -C "$engine" init -q # or `git apply` would skip files outside a repository's index
for p in $(grep -o 'experiments/[a-z0-9-]*\.patch' "$build" | cut -d/ -f2 | grep -v '^pumpkin-java-multiversion-native'); do
  git -C "$engine" apply "$patches/$p"
done
git init -q "$engine/pumpkin-java-multiversion"
git -C "$engine/pumpkin-java-multiversion" fetch -q --depth 1 https://github.com/Pumpkin-MC/pumpkin-java-multiversion.git "$translator"
git -C "$engine/pumpkin-java-multiversion" checkout -q --detach FETCH_HEAD
git -C "$engine/pumpkin-java-multiversion" apply "$patches/pumpkin-java-multiversion-native.patch"
mkdir -p "$engine/pumpkin-hybrid-compat"; cp -r "$compat/." "$engine/pumpkin-hybrid-compat/"
cp "$compat/Cargo.lock" "$engine/pumpkin-hybrid-compat/tests/experiments/cooking-pot-world/Cargo.lock"
echo "Falta generar los datos (con las herramientas de LOCAL en el PATH):"
echo "  cargo +1.100.0 run --locked --manifest-path $engine/Cargo.toml -p pumpkin-codegen -- item"
echo "  cargo +1.100.0 run --locked --manifest-path $engine/Cargo.toml -p pumpkin-codegen -- structures dimension recipes entity_type"
