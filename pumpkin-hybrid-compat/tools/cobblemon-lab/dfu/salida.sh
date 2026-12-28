#!/usr/bin/env bash
# Host tests and the scenarios of leaving and coming back.
cd @LAB@; : > heat.log
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep 'test result\|FAILED\|panicked\|^error' -A6 dfu/th.out | head -40; grep -q 'test result: ok' dfu/th.out || exit 1
bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
for e in guarda vuelve; do bash heatguard.sh bash dfu/uno.sh $e; echo "$e: $(grep -ac 'left the game' dfu/boot-$e.log) salidas"; done; grep PARADO heat.log; echo fin
