#!/usr/bin/env bash
# Unit tests of packed-proto-chunks.patch and then the 40-minute game with it.
cd @LAB@; : > heat.log
bash heatguard.sh bash dfu/prueba-plantillas.sh proto_chunk_test::resume > dfu/pp.out 2>&1; grep '^error' -A8 dfu/pp.out | head -40; grep 'test \|panicked' dfu/pp.out | tail -15
grep -q 'test result: ok. [1-9]' dfu/pp.out || exit 1
ANTES=plantillas bash dfu/partida.sh compactos
