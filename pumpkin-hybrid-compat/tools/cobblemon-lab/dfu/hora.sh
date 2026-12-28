#!/usr/bin/env bash
# medir.sh, then the endurance scenario given (hora: one hour) on the perf host with its memory log.
M=@LAB@; cd $M
LINEAS=30 bash dfu/medir.sh || exit 1
export HOST_BIN=$M/target-host/perf/cooking-pot-world-test MEDIR=1 E=${1:-hora}
bash dfu/memoria.sh > dfu/memoria.out & log=$!
BOT_TIMEOUT=3900 WAIT=4600 bash heatguard.sh bash dfu/uno.sh $E; kill $log 2>/dev/null
B=dfu/boot-$E.log; echo "== $E"; grep -a '^LOCK\|^PERMANENT\|^RECLAIM\|^HOLES\|^COLLECT' $B | cut -c1-230; echo "atrasos: $(grep -ac overloaded $B)"; grep -a overloaded $B | cut -c5-110 | tail -20
grep -a 'REFUSED\|EXCEPT\|estado [0-9]\|falló\|panicked' $B | cut -c1-200 | sort | uniq -c | sort -rn | head; tail -3 dfu/bot-$E.out | cut -c1-200
awk 'NR%8==1' dfu/memoria.out; grep PARADO heat.log; sort -k2 heat.log | tail -1; date +%T
