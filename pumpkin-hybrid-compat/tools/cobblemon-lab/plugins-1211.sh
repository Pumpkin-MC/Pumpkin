#!/usr/bin/env bash
# Row 11 plugin scenarios in an instance of a 1.21.1 mod, with a vanilla 1.21.1 client, vs Paper's reference.
L=@LOCAL@; M=$L/claude-mv; T=$L/claude-bk.trial; B=$M/wt/pumpkin-hybrid-compat/benchmarks; cd $B
for s in ${SCENARIOS:-betterwarps simplewarps spawn tpspawn colors}; do
  rm -rf $T/pumpkin-1211-$s; bash $L/claude-tools/memguard.sh 7 || exit 1
  VANILLA=1.21.1 TAG=-1211 EXTRA_MODS=$M/probe-1211/mods PLUGINS=$L/claude-row11/sets/$s COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat HOST_BIN=${HOST_BIN:-$M/target-host/debug/cooking-pot-world-test} timeout 1800 systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 python3 bukkit_plugins.py pumpkin $T $L $s > $T/pumpkin-1211-$s.out 2>&1
  echo "== $s: $(TEXT=1 TAG=-1211 python3 bukkit_plugins.py compare $T $L $s 2>&1 | head -1)"; TEXT=1 TAG=-1211 python3 bukkit_plugins.py compare $T $L $s 2>&1 | grep DIFF | cut -c1-300
done
