#!/usr/bin/env bash
# Builds the launcher (iter) and runs the compat crate's tests, capped. Args: extra test filter.
L=@LOCAL@; M=@LOCAL@/claude-mv
rsync -a --checksum --exclude=target --exclude=.aot-cache --exclude=Cargo.lock $M/wt/pumpkin-hybrid-compat/ $M/Pumpkin/pumpkin-hybrid-compat/
bash $L/claude-tools/memguard.sh 8 || exit 1
export PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup PUMPKIN_JAVA=$L/java25/bin/java CARGO_BUILD_JOBS=${JOBS:-3}
run() { systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 nice cargo +1.100.0 "$1" --profile iter -p pumpkin-hybrid-compat --manifest-path $M/Pumpkin/pumpkin-hybrid-compat/Cargo.toml --target-dir $M/target-compat "${@:2}"; }
run build 2>&1 | grep -E "^(error|warning: unused)|Finished" -A4 | head -30
run test "$@" 2>&1 | grep -E "^test result|FAILED|panicked|^error" | head -30
