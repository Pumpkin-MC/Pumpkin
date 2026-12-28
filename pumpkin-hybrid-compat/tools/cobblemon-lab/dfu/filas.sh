#!/usr/bin/env bash
# Rows 10 and 11 and Ore Growth on the claude-mv binaries against the references already recorded, one at a time, capped.
L=@LOCAL@; M=$L/claude-mv; B=$M/wt/pumpkin-hybrid-compat/benchmarks
export HOST_BIN=$M/target-host/debug/cooking-pot-world-test COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat
CAP="systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=6G -p MemorySwapMax=0"
cat $HOST_BIN > /dev/null; cd $B
for t in neoev:neoforge_events cd:crate_delight el:elevator; do n=${t%%:*}; s=${t##*:}; T=$L/claude-$n.trial; rm -rf "${T:?}/pumpkin"; echo "== $s $(date +%T)"
  bash $L/claude-tools/memguard.sh 6 && MODS=$T/mods $CAP nice python3 $s.py pumpkin $T $L > $T/run.out 2>&1; python3 $s.py compare $T $L 2>&1 | tail -4 | cut -c1-300; done
T=$L/claude-tr.trial; rm -rf "${T:?}/pumpkin-forge"; echo "== trapdoors (forge) $(date +%T)"; bash $L/claude-tools/memguard.sh 6 && PUMPKIN_LOADER=forge MODS=$T/mods $CAP nice python3 trapdoors.py pumpkin $T $L > $T/run.out 2>&1; REF=forge SIDE=pumpkin-forge python3 trapdoors.py compare $T $L 2>&1 | tail -4 | cut -c1-300
T=$L/claude-bk.trial; export PAPER_JAR=$L/runtime-bench/fabric/plugins/data/patchbukkit/cache/paper/paper-26.3-205.jar PAPER=$L/aot-paper-oracle.1IRYfX
for s in betterwarps spawn simplewarps tpspawn colors; do rm -rf "${T:?}/pumpkin-$s"; echo "== bukkit $s $(date +%T)"
  bash $L/claude-tools/memguard.sh 6 && PLUGINS=$L/claude-row11/sets/$s $CAP nice python3 bukkit_plugins.py pumpkin $T $L $s > $T/pumpkin-$s.out 2>&1; PLUGINS=$L/claude-row11/sets/$s python3 bukkit_plugins.py compare $T $L $s 2>&1 | tail -4 | cut -c1-300; done
T=$L/claude-og.work; rm -rf "${T:?}/pumpkin"; echo "== ore growth $(date +%T)"; export PYTHONPATH=$B:$L/pot-engine-registry.hIZ9ZA/worldgen-contract.LCq3Ic/python
bash $L/claude-tools/memguard.sh 6 && MODS=$T/mods timeout 1500 $CAP nice python3 ore_growth.py pumpkin $T $L > $T/pumpkin.out 2>&1; python3 ore_growth.py compare $T $L 2>&1 | tail -4 | cut -c1-300
echo "FIN $(date +%T)"
