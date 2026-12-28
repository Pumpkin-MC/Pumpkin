#!/usr/bin/env bash
# What keeps the objects of PATHS alive, at each full collection of a scenario on the perf host.
M=@LAB@; cd $M; : > heat.log
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
E=${1:-resistencia}
export HOST_BIN=$M/target-host/perf/cooking-pot-world-test MEDIR=1 PATHS=${PATHS:-PokemonEntity|pathfinder/Node|SpawningZone\$BlockData|MoLangFunctions\$\$Lambda\$17}
BOT_TIMEOUT=1300 WAIT=2000 bash heatguard.sh bash dfu/uno.sh $E
grep -a '^PATHS\|^COLLECT\|^CONSTANTS' dfu/boot-$E.log | cut -c1-900; grep PARADO heat.log; date +%T
