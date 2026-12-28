#!/usr/bin/env bash
# The corpus mods that use the frontend's Gson model, on the claude-mv binaries, one at a time, capped.
L=@LOCAL@; M=$L/claude-mv; B=$M/wt/pumpkin-hybrid-compat/benchmarks
export HOST_BIN=$M/target-host/debug/cooking-pot-world-test COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat
bash $M/build-host.sh > $M/build-host.log 2>&1 || exit 1
cat $HOST_BIN > /dev/null
{
cd $B
for t in ft:fallingtree sk:starter_kit vn:villager_names; do n=${t%%:*}; s=${t##*:}; T=$L/claude-$n.trial; rm -rf "${T:?}/pumpkin"
  bash $L/claude-tools/memguard.sh 6 && MODS=$T/mods systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=6G -p MemorySwapMax=0 nice python3 $s.py pumpkin $T $L > $T/run.out 2>&1
  echo "== $s"; python3 $s.py compare $T $L | cut -c1-300; done
T=$L/claude-fsav.work; cd $T; bash $L/claude-tools/memguard.sh 6 && PYTHONPATH=$T:$B:$L/pot-engine-registry.hIZ9ZA/worldgen-contract.LCq3Ic/python MODS=$T/mods CENTER=-3,-4 RADIUS=2 timeout 1500 systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=5G -p MemorySwapMax=0 python3 terrain.py pumpkin $T $L > $T/pumpkin.out 2>&1
echo "== flat savanna"; tail -3 $T/pumpkin.out | cut -c1-300; PYTHONPATH=$T:$B:$L/pot-engine-registry.hIZ9ZA/worldgen-contract.LCq3Ic/python python3 terrain.py compare $T $L 2>&1 | tail -4 | cut -c1-300
W=$L/claude-fjm.work; bash $L/claude-tools/memguard.sh 7 && (cd $W && rm -rf pumpkin pumpkin.out && MODS=$W/mods timeout 2400 systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 python3 $B/first_join_message.py pumpkin $W $L > pumpkin.out 2>&1); echo "== fjm"; (cd $W && PYTHONPATH=$B python3 $B/first_join_message.py compare $W $L | head -4)
echo FIN
} > $M/gson-regress.out 2>&1
