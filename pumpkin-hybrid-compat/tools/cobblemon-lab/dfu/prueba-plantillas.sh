#!/usr/bin/env bash
# The unit test of template-cache-limit.patch, in the engine's own workspace; downloads nothing.
L=@LOCAL@; M=$L/claude-mv
bash $L/claude-tools/memguard.sh 8 || exit 1
PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup \
CARGO_BUILD_JOBS=2 systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 nice \
cargo +1.100.0 test --offline --manifest-path $M/Pumpkin/Cargo.toml --target-dir $M/target-host -p pumpkin-world --lib ${1:-template::cache}
