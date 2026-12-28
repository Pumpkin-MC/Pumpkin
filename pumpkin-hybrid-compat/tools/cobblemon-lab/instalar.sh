#!/usr/bin/env bash
# Sets the lab up on a machine: bash instalar.sh LOCAL [BASE]
# LOCAL holds the toolchains and the inputs (the old `.local`); the lab goes to LOCAL/claude-mv, with `wt`
# pointing to this repository. BASE is the directory with the other checkouts (default: LOCAL/../..).
set -euo pipefail
[[ $# -ge 1 ]] || { sed -n 2,4p "$0"; exit 2; }
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P); repo=$(git -C "$here" rev-parse --show-toplevel)
mkdir -p "$1"; local_dir=$(realpath -- "$1"); base=$(realpath -m -- "${2:-$local_dir/../..}"); lab=$local_dir/claude-mv
mkdir -p "$lab/dfu" "$lab/fabric-1211/mods" "$local_dir/claude-tools"
for f in $(cd "$here" && find . -type f ! -name instalar.sh ! -name motor.sh ! -name README.md); do
  to=$lab/$f; [[ $f != ./claude-tools/* ]] || to=$local_dir/$f
  [[ ! -e $to ]] || cp -- "$to" "$to.antes"
  sed -e "s#@LAB@#$lab#g" -e "s#@LOCAL@#$local_dir#g" -e "s#@BASE@#$base#g" "$here/$f" > "$to"
done
[[ -e $lab/wt ]] || ln -s "$repo" "$lab/wt"
echo "$lab"
