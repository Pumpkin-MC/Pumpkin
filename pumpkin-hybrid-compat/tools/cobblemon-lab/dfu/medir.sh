#!/usr/bin/env bash
# The perf host once, then the variants given (the tests already passed on these sources).
M=@LAB@; cd $M; : > heat.log
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
echo "compilado $(date +%T)"; SOLO=1 bash dfu/variantes.sh "$@"
