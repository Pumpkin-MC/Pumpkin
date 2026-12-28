#!/usr/bin/env bash
# Debug host of claude-mv/Pumpkin (patched 554e72167 + compat of the worktree) into claude-mv/target-host.
L=@LOCAL@; M=$L/claude-mv
rsync -a --checksum --exclude=target --exclude=.aot-cache --exclude=Cargo.lock $M/wt/pumpkin-hybrid-compat/ $M/Pumpkin/pumpkin-hybrid-compat/
bash $L/claude-tools/memguard.sh 8 || exit 1
# Pumpkin/.git is a stub: pumpkin-core's build.rs watches .git/HEAD, and without it recompiles every time.
PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup PUMPKIN_JAVA=$L/java25/bin/java \
CARGO_BUILD_JOBS=${JOBS:-2} systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=${MEM:-8G} -p MemorySwapMax=0 nice \
cargo +1.100.0 test --manifest-path $M/Pumpkin/pumpkin-hybrid-compat/tests/experiments/cooking-pot-world/Cargo.toml --target-dir $M/target-host ${FEATURES-"--features=wide-block-state-ids"} "$@"
