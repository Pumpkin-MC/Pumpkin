#!/usr/bin/env bash
# Compiler and host tests, the perf host, the wild scenario with freed memory spoiled (POISON) and the 20-minute endurance one with its memory log.
M=@LAB@; cd $M
: > heat.log; rm -f dfu/tc-raw.out dfu/th.out; bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -50; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -60; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { tail -20 dfu/perf.out; exit 1; }
report() {
  B=dfu/boot-$1.log
  grep -a '^LOCK\|^PERMANENT\|^RECLAIM\|^CONSTANTS\|^HOLES' $B; grep -a '^COLLECT' $B | cut -c1-250 | awk 'NR<=6{print} {l[NR]=$0} END{print NR" recogidas"; for(i=NR-3;i<=NR;i++) if(i>6) print l[i]}'; grep -a '^LIVE' $B | tail -10; grep -a '^SLOT' $B | head -${SLOTS:-0}; echo "atrasos: $(grep -ac overloaded $B)"; echo "estado 3: $(grep -ac 'estado 3\|Ok(3)' $B)"; grep -a 'joined the game' $B | cut -c5-20; grep -a -m1 'estado 3\|Ok(3)' $B | cut -c5-60
  grep -a '^RETAIN\|^WHOLE' $B | sed -E 's/^WHOLE ([0-9]+) bytes, [0-9]+ roots/WHOLE \1/' | awk '/^RETAIN/{k="RETAIN "$2;n[k]++} /^WHOLE/{b=$2;$2="";n[$0]++;t[$0]+=b} END{for(k in n) print n[k], int(t[k]/1048576)" MiB", k}' | sort -k2 -rn | head -14
}
export HOST_BIN=$M/target-host/perf/cooking-pot-world-test MEDIR=1
[[ -n "$SOLO" ]] || { POISON=1 bash dfu/uno.sh salvajes | tee dfu/veneno.out; report salvajes; grep -a -c '^POKEMON' dfu/bot-salvajes.out; grep -a 'estado [0-9]\|Ok([0-9]' dfu/boot-salvajes.log | grep -v 'ServerStopping' | grep -q 'estado [^3]\|Ok([^3]\|estado 3[0-9]' && { echo 'PARO: hay errores que no son arena llena'; exit 1; }; }
[[ -z "$CORTA" ]] || exit 0
bash dfu/memoria.sh > dfu/memoria.out & log=$!
BOT_TIMEOUT=1300 WAIT=2000 bash dfu/uno.sh resistencia; kill $log 2>/dev/null; report resistencia
awk 'NR%3==1' dfu/memoria.out; date +%T
