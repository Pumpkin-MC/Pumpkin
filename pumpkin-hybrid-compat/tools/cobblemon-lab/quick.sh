#!/usr/bin/env bash
# One iteration in the foreground budget: cob-wait.sh in the background, waits up to 9.5 min.
cd @LAB@
export SKIP_MIXINS=${SKIP_MIXINS-} SKIP_DATA=${SKIP_DATA-}
[[ "$1" == wait ]] || ! pgrep -f cob-wait.sh > /dev/null || { echo "YA HAY UN CICLO"; exit 1; }
[[ "$1" == wait ]] || { : > heat.log; JOBS=1 MEM=9500M setsid nohup bash cob-wait.sh > cob-wait.out 2>&1 < /dev/null & sleep 5; }
for i in $(seq 57); do pgrep -f cob-wait.sh > /dev/null || break; [ cob-boot/boot.log -nt cob-wait.out ] && [ $i -gt 3 ] && tail -1 cob-boot/boot.log 2> /dev/null | grep -aq "volcado un" && { echo CAIDA; break; }; sleep 10; done
tail -1 heat.log; pgrep -f cob-wait.sh > /dev/null && { echo EN CURSO; exit; }
tail -30 cob-wait.out | cut -c1-330; tail -6 cob-boot.out | cut -c1-200
grep -a 'sin servir el codec' cob-boot/boot.log | cut -c1-200 | sort | uniq -c
grep -a '^PERMANENT\|^LOCK' cob-boot/boot.log
