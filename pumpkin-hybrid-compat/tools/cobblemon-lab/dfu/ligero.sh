#!/usr/bin/env bash
# Compiler and host tests, then scenario $1 on the debug host (PERF=1: the perf one, rebuilt) with its memory log and what the module keeps.
M=@LAB@; cd $M; : > heat.log; E=${1:-salvajes}
if [[ -z "$SOLO" ]]; then
rm -f dfu/tc-raw.out dfu/th.out; bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -60; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -60; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
[[ -z "$PERF" ]] || JOBS=3 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
fi
export HOST_BIN=$M/target-host/${PERF:+perf}/cooking-pot-world-test MEDIR=1; [[ -n "$PERF" ]] || HOST_BIN=$M/target-host/debug/cooking-pot-world-test
stage(){ echo "-- $1 $(date +%T)"; }; stage escenario
bash dfu/memoria.sh > dfu/memoria.out & log=$!
BOT_TIMEOUT=${T:-1300} WAIT=${W:-2000} bash heatguard.sh bash dfu/uno.sh $E; kill $log 2>/dev/null
B=dfu/boot-$E.log; grep -a '^GREW\|^COLLECT' $B | cut -c1-230 | head -60; grep -a '^PATHS' $B | tail -${N:-40} | cut -c1-500
grep -a '^PERMANENT\|^RECLAIM\|^HOLES\|^CONSTANTS\|^LOCK' $B | cut -c1-260; echo "atrasos: $(grep -ac overloaded $B)"
grep -a 'REFUSED\|EXCEPT\|estado [0-9]\|panicked' $B | cut -c1-200 | sort | uniq -c | sort -rn | head
[[ -z "$PERFIL_DE" ]] || python3 dfu/perfil-muestras.py cob-boot/profile.txt $(ls -td cob-boot/.aot-cache/general/*/ | head -1) $HOST_BIN cob-boot/compile-trace.log > dfu/perfil-$E.txt
awk -v s=${CADA:-1} 'NR%s==0' dfu/memoria.out; grep PARADO heat.log; date +%T
