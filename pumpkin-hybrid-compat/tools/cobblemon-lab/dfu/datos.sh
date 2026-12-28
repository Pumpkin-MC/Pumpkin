#!/usr/bin/env bash
# Engine's own tests of runtime tags.
L=@LOCAL@; M=$L/claude-mv; bash $L/claude-tools/memguard.sh 8 || exit 1
PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup CARGO_BUILD_JOBS=1 systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=9G -p MemorySwapMax=0 nice \
cargo +1.100.0 test --offline --manifest-path $M/Pumpkin/Cargo.toml -p pumpkin-data --lib --target-dir $M/target-host dynamic_tag
