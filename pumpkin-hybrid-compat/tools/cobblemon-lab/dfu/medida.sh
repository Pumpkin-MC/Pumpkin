#!/usr/bin/env bash
# Tests, perf host and the 20-minute Cobblemon game, kept as *-res-$1.
M=@LAB@; cd $M
PERF=1 PERFIL_DE=1 T=1400 W=4000 CADA=6 N=5 bash dfu/ligero.sh resistencia ; cp dfu/memoria.out dfu/memoria-$1.out; cp dfu/perfil-resistencia.txt dfu/perfil-res-$1.txt; cp dfu/boot-resistencia.log dfu/boot-res-$1.log
grep -a '^ARENA [0-9]* MiB in' dfu/boot-res-$1.log | tail -4
