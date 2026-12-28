#!/usr/bin/env bash
# One 26.3 harness on the claude-mv binaries: una.sh TRIAL SCRIPT [forge]; TRACE=1 for the module's traces. Prints the result and the end of the log.
L=@LOCAL@; M=$L/claude-mv; B=$M/wt/pumpkin-hybrid-compat/benchmarks; T=$L/$1; cd $B
export HOST_BIN=${HOST_BIN:-$M/target-host/debug/cooking-pot-world-test} COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat MODS=$T/mods
export PYTHONPATH=$B:$L/pot-engine-registry.hIZ9ZA/worldgen-contract.LCq3Ic/python
[[ -z "$TRACE" ]] || export PUMPKIN_AOT_TRACE=1
S=pumpkin; if [[ $3 == forge ]]; then export PUMPKIN_LOADER=forge; S=pumpkin-forge; fi
rm -rf "${T:?}/$S"; bash $L/claude-tools/memguard.sh 6 || exit 1
timeout 1500 systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=6G -p MemorySwapMax=0 nice python3 $2.py pumpkin $T $L > $T/run.out 2>&1
echo "== $2 $(date +%T)"; if [[ $3 == forge ]]; then export REF=forge SIDE=pumpkin-forge; fi; python3 $2.py compare $T $L 2>&1 | tail -4 | cut -c1-300
[[ -z "$TRACE" ]] || grep -a -v "^FN \|^SITE \|^CLASS \|^HELPER \|^UNSITE" $T/$S/cold.log | tail -${N:-14} | cut -c1-400
