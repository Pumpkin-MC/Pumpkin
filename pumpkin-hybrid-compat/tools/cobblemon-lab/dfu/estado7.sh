#!/usr/bin/env bash
# Tests and perf host, then the 20-minute game with the cast-traced module ($1=POISON spoils what is freed).
M=@LAB@; cd $M; G=cob-boot/.aot-cache/general
A=0cd26d72b3ee73b9aae43eee9d5b939bc92c3c21647c5f95319419d599b9b0f2
rm -f dfu/th.out; bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -60; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
mv $G/$A dfu/modulo-normal/ && mv dfu/modulo-casts/$A $G/ || exit 1
export HOST_BIN=$M/target-host/perf/cooking-pot-world-test POISON=$1; : > heat.log
BOT_TIMEOUT=1400 WAIT=4000 bash heatguard.sh bash dfu/uno.sh resistencia
mv $G/$A dfu/modulo-casts/ && mv dfu/modulo-normal/$A $G/ && echo "módulo normal restaurado"
B=dfu/boot-resistencia.log; cp $B dfu/boot-estado7.log
grep -a 'estado [0-9]' $B | cut -c1-200 | sort | uniq -c | head
grep -a 'REFUSED' $B | cut -c1-300 | sort | uniq -c | sort -rn | head -20
echo "STALE: $(grep -ac '^STALE' $B)"; grep -a -A12 -m3 '^STALE' $B | cut -c1-260
grep -a '^PERMANENT\|^CONSTANTS' $B | cut -c1-200; grep PARADO heat.log; date +%T
