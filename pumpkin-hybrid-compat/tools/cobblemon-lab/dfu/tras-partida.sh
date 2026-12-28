#!/usr/bin/env bash
# After the running game: rebuild times (twice: the first writes the list to read ahead) and the guardrails auditor.
M=@LAB@; cd $M
while pgrep -f 'variantes.sh exacta' > /dev/null; do sleep 5; done
bash dfu/cuanto.sh; echo ======; bash dfu/cuanto.sh
L=@LOCAL@
PATH=$L/cargo/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup CARGO_BUILD_JOBS=2 systemd-run --user --scope -q -p CPUQuota=170% -p MemoryMax=6G -p MemorySwapMax=0 nice cargo +1.100.0 build --release --manifest-path ~/.claude/skills/rust-engineering-guardrails/tools/rust-guardrails/Cargo.toml --target-dir $L/rust-guardrails-target 2>&1 | tail -3
$L/rust-guardrails-target/release/rust-guardrails --version
