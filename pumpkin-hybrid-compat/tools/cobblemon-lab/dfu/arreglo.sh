#!/usr/bin/env bash
# Compiler and host tests, both debug binaries, then the row 10 harnesses and Ore Growth.
M=@LAB@; cd $M; : > heat.log
bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -60; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
bash heatguard.sh bash build-compat.sh > dfu/bc.out 2>&1 || { tail -20 dfu/bc.out; exit 1; }
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -60; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
bash heatguard.sh bash dfu/fila10.sh; grep PARADO heat.log; date +%T
