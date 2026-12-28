#!/usr/bin/env bash
# build.sh: syncs the Feature tree into the a49 checkout, then builds the test host (debug) and
# the compat binary (${COMPAT_PROFILE:-iter}), one at a time, each capped at 6 GiB (peaks ~3 GiB).
set -o pipefail
L=@LOCAL@
W=$L/claude-work-a49/pumpkin-hybrid-compat
export PATH=$L/cargo/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup
bash $L/claude-ac.work/sync.sh || exit 1
# No MemoryHigh: a rustc near it is throttled for hours instead of killed (pumpkin_data needs ~6 GiB).
cap() { systemd-run --user --scope -q -p MemoryMax=${CAP:-9G} -p MemorySwapMax=0 nice -n 10 "$@"; }
bash $L/claude-tools/memguard.sh 9 || exit 1
CARGO_BUILD_JOBS=${JOBS:-2} CARGO_TARGET_DIR=$L/work-a49-target cap cargo +1.100.0 build -q --manifest-path $W/tests/experiments/cooking-pot-world/Cargo.toml 2>&1 | grep -E "^(error|warning: unused)" -A12 | head -80
bash $L/claude-tools/memguard.sh 6 || exit 1
CARGO_TARGET_DIR=$L/compat-a49-target cap cargo +1.100.0 build -q --profile ${COMPAT_PROFILE:-iter} --manifest-path $W/Cargo.toml 2>&1 | grep -E "^error" -A12 | head -60
ls -la $L/work-a49-target/debug/cooking-pot-world-test $L/compat-a49-target/${COMPAT_PROFILE:-iter}/pumpkin-hybrid-compat
