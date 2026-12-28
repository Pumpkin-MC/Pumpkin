#!/usr/bin/env bash
# Everything before a commit: compiler and host tests, POISON wild game, Cobblemon scenarios on the debug host, then the 26.3 mods.
M=@LAB@; cd $M; : > heat.log; paso(){ echo "-- $1 $(date +%T)"; }
paso compilador; bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -40; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
paso servidor; bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -40; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
paso construir; bash heatguard.sh bash build-compat.sh > dfu/bc.out 2>&1 || { tail -20 dfu/bc.out; exit 1; }
bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
paso veneno; POISON=1 bash heatguard.sh bash dfu/uno.sh veneno; grep -a -c "^POKEMON" dfu/bot-veneno.out; tail -4 dfu/bot-veneno.out | cut -c1-200
for e in ${ESCENARIOS:-combate captura entrenador cultivos fosil habitat sueltas olla pc trato guarda vuelve}; do paso $e; bash heatguard.sh bash dfu/uno.sh $e; grep -a 'FIN\|MAL\|expulsado' dfu/bot-$e.out | cut -c1-160 | head -4; grep -a 'exit=\|estado [0-9]' dfu/boot-$e.log | sort | uniq -c | cut -c1-200 | head -5; done
paso regresiones; rm -f full-regress.out; bash heatguard.sh bash full-regress.sh; cut -c1-260 full-regress.out; bash heatguard.sh bash dfu/fila10.sh; grep PARADO heat.log; paso fin
