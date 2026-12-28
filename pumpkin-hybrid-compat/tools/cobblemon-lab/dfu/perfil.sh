#!/usr/bin/env bash
# Scenario $1 on the debug host with traces and jemalloc's heap profile, whose last dumps it sums up by function.
M=@LAB@; cd $M; : > heat.log; E=${1:-salvajes}
bash dfu/memoria.sh > dfu/memoria.out & log=$!
PERFIL=1 BOT_TIMEOUT=600 WAIT=2000 bash heatguard.sh bash dfu/uno.sh $E; kill $log 2>/dev/null
B=dfu/boot-$E.log; grep -a '^GREW\|^COLLECT' $B | cut -c1-260 | head -40; grep -a '^PERMANENT\|^HOLES\|^CONSTANTS\|^LOCK' $B | cut -c1-200
grep -a 'REFUSED\|estado [0-9]\|UNSITE' $B | cut -c1-260 | sort | uniq -c | sort -rn | head; awk 'NR%2==0' dfu/memoria.out; grep PARADO heat.log
ls dfu/perfil/*.heap | wc -l; f=$(ls -t dfu/perfil/*.heap | sed -n 3p)
jeprof --text --inuse_space target-host/debug/cooking-pot-world-test $f 2>/dev/null | head -45; echo; jeprof --text --cum --inuse_space target-host/debug/cooking-pot-world-test $f 2>/dev/null | head -90 | cut -c1-200; date +%T
