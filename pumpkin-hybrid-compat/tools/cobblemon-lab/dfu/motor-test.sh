#!/usr/bin/env bash
# Tests of an engine crate, capped: motor-test.sh CRATE [FILTER...]
L=@LOCAL@; M=$L/claude-mv; bash $L/claude-tools/memguard.sh 8 || exit 1
PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup PUMPKIN_JAVA=$L/java25/bin/java CARGO_BUILD_JOBS=${JOBS:-1} CARGO_INCREMENTAL=0 \
systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=${MEM:-8G} -p MemorySwapMax=0 nice cargo +1.100.0 test --config "profile.dev.package.pumpkin-data.debug-assertions=false" --lib -p "$1" --manifest-path $M/Pumpkin/Cargo.toml --target-dir $M/target-motor "${@:2}"
