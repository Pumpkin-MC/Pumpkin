#!/usr/bin/env bash
# FallingTree against Pumpkin, once, capped. TRACE=1 for the module's trace.
L=@LOCAL@; M=$L/claude-mv
export HOST_BIN=$M/target-host/debug/cooking-pot-world-test COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat
[ -n "$TRACE" ] && export PUMPKIN_AOT_TRACE=1
cd $M/wt/pumpkin-hybrid-compat/benchmarks; T=$L/claude-ft.trial; rm -rf "${T:?}/pumpkin"
bash $L/claude-tools/memguard.sh 6 && MODS=$T/mods timeout 560 bash $M/heatguard.sh systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=6G -p MemorySwapMax=0 nice python3 fallingtree.py pumpkin $T $L > $T/run.out 2>&1
tail -1 $T/run.out | cut -c1-200; python3 fallingtree.py compare $T $L 2>&1 | tail -1 | cut -c1-200
sed 's/\x1b\[[0-9;]*m//g' $T/pumpkin/*.log | grep -a 'falló con el estado' | sed 's/^[0-9:]* *//' | sort | uniq -c
