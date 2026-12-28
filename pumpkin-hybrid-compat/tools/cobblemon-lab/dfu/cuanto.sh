#!/usr/bin/env bash
# How long the perf host takes after a change in the compat crate and in the host (only their dates change).
M=@LAB@; cd $M; : > heat.log
P=Pumpkin/pumpkin-hybrid-compat; touch $P/src/aot/general_runtime.rs
timeout 900 bash dfu/pulso.sh > dfu/pulso2.out 2>&1 & s=$SECONDS
JOBS=3 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/cuanto.out 2>&1; echo "$((SECONDS - s)) s en total"; grep -a 'Finished\|^error' dfu/cuanto.out
cut -c1-140 dfu/pulso2.out; sort -t' ' -k2 -r heat.log | head -1
