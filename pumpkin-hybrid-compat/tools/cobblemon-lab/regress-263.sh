#!/usr/bin/env bash
# Fabric code mods of 26.3 on the claude-mv binaries: FJM+Collective, Alternate Current, XP Tome components.
L=@LOCAL@; M=$L/claude-mv; B=$M/wt/pumpkin-hybrid-compat/benchmarks
export HOST_BIN=$M/target-host/debug/cooking-pot-world-test COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat
cat $HOST_BIN > /dev/null
W=$L/claude-fjm.work; bash $L/claude-tools/memguard.sh 7 && (cd $W && bash run.sh pumpkin > /dev/null 2>&1); echo "== fjm"; (cd $W && bash run.sh compare 2>&1 | head -4)
W=$L/claude-ac.work/wire; bash $L/claude-tools/memguard.sh 6 && (cd $W && bash run.sh pumpkin > /dev/null 2>&1); echo "== ac"; (cd $W && PYTHONPATH=$B:$L/pot-engine-registry.hIZ9ZA/worldgen-contract.LCq3Ic/python python3 wire.py compare $W $L 2>&1 | tail -2)
W=$L/claude-xptome.work/components; bash $L/claude-tools/memguard.sh 6 && (cd $W && bash run.sh pumpkin > /dev/null 2>&1); echo "== xptome components"; (cd $W && bash run.sh compare 2>&1 | tail -3)
