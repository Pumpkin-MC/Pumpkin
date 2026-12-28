#!/usr/bin/env bash
# build-compat.sh: sync, then build only the compat binary (${COMPAT_PROFILE:-iter}), capped.
set -o pipefail
L=@LOCAL@
W=$L/claude-work-a49/pumpkin-hybrid-compat
export PATH=$L/cargo/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup
bash $L/claude-ac.work/sync.sh || exit 1
bash $L/claude-tools/memguard.sh 6 || exit 1
CARGO_TARGET_DIR=$L/compat-a49-target systemd-run --user --scope -q -p MemoryMax=6G -p MemoryHigh=5G -p MemorySwapMax=0 nice -n 10 cargo +1.100.0 build -q --profile ${COMPAT_PROFILE:-iter} --manifest-path $W/Cargo.toml 2>&1 | grep -E "^error" -A14 | head -80
