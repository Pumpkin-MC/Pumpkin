#!/usr/bin/env bash
# pumpkin-data's block tests, the compiler's, then the scenarios named.
cd @LAB@
bash heatguard.sh bash dfu/test-data.sh block_registry > dfu/td.out 2>&1; grep -A14 '^error' dfu/td.out | cut -c1-200 | head -40; grep 'test result\|FAILED\|panicked' dfu/td.out
bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep 'test result\|FAILED\|panicked\|^error' dfu/tc-raw.out | head
bash dfu/uno.sh "$@"
