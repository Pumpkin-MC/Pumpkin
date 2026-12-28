#!/usr/bin/env bash
# Builds the unpatched upstream server (oficial/, git archive of 554e72167) with the perf host's profile. Offline.
L=@LOCAL@; M=$L/claude-mv
mkdir -p $M/oficial/.git; [[ -e $M/oficial/.git/HEAD ]] || echo 554e72167765108b7bdeac70b96b36148a6d943e > $M/oficial/.git/HEAD
bash $L/claude-tools/memguard.sh 9 || exit 1
PATH=$L/cargo/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup CARGO_BUILD_JOBS=1 GIT_VERSION=554e72167 \
systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=11G -p MemorySwapMax=0 nice \
cargo +1.100.0 build --offline --locked --manifest-path $M/oficial/Cargo.toml -p pumpkin --target-dir $M/target-oficial --profile perf \
  --config 'profile.perf.inherits="release"' --config 'profile.perf.lto=false' --config 'profile.perf.incremental=false' --config 'profile.perf.codegen-units=256'
