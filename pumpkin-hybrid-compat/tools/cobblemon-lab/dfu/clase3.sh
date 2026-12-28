#!/usr/bin/env bash
# The wrong-class hunt: tests and builds, a boot that compiles the module with its casts traced, then two long games (collecting very often, and as usual).
M=@LAB@; cd $M; : > heat.log
bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -60; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
bash heatguard.sh bash build-compat.sh > dfu/bc.out 2>&1 || { tail -20 dfu/bc.out; exit 1; }
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -60; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
echo "compilado $(date +%T)"; CASTS=1 BOT_TIMEOUT=600 WAIT=2000 bash heatguard.sh bash dfu/uno.sh objetos; grep -ac '^SITE' cob-boot/compile-trace.log; so=$(ls -td cob-boot/.aot-cache/general/*/ | head -1); echo "módulo $so"; grep -qar pumpkin_cast_failed "$so" && nm "$so"/*.so | grep cast_failed || { echo 'EL MÓDULO NO LLEVA EL REGISTRO'; }; grep -a '^CAST' cob-boot/boot.log | cut -c1-300 | sort | uniq -c | sort -rn | head
SOLO=1 bash dfu/variantes.sh clase32:8:32 plant96:8:96; grep -a '^CAST' dfu/boot-res-clase32.log dfu/boot-res-plant96.log | cut -c1-700 | head -20
MEM=11G bash heatguard.sh bash dfu/motor-test.sh pumpkin-world structure > dfu/mt.out 2>&1; grep -A12 '^error' dfu/mt.out | cut -c1-200 | head -60; grep 'test result\|FAILED\|panicked' dfu/mt.out; grep -q 'test result: ok' dfu/mt.out || echo 'MOTOR SIN PROBAR'
