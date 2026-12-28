#!/usr/bin/env bash
# The wild scenario measured on the perf host, Cobblemon's scenarios on the debug one, then the 26.3 mods.
M=@LAB@; cd $M; : > heat.log
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { tail -20 dfu/perf.out; exit 1; }
MEDIR=1 HOST_BIN=$M/target-host/perf/cooking-pot-world-test bash dfu/uno.sh salvajes
grep -a '^LOCK\|^PERMANENT\|^RECLAIM\|^CONSTANTS\|^COLLECT\|^SLOT' dfu/boot-salvajes.log | cut -c1-260
unset MEDIR HOST_BIN
bash dfu/uno.sh ${ESCENARIOS:-combate entrenador cultivos pocion te olla pc trato logros dispensa vuelve}
rm -f full-regress.out; bash heatguard.sh bash full-regress.sh; cut -c1-300 full-regress.out; grep PARADO heat.log; date +%T
