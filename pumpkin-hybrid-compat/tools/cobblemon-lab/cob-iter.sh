#!/usr/bin/env bash
# Host change -> rebuild host -> boot Cobblemon (cached module) with call trace -> next refusal.
M=@LOCAL@/claude-mv
bash $M/build-host.sh > $M/build-host.log 2>&1 || { grep -a "^error" -A7 $M/build-host.log | head -30; exit 1; }
CALLS=1 KEEP=1 WAIT=${WAIT:-300} timeout 1800 bash $M/cob-boot.sh > $M/cob-boot.out 2>&1
grep -a "^CALL" $M/cob-boot/boot.log | tail -${N:-8} | cut -c1-220
sed 's/\x1b\[[0-9;]*m//g' $M/cob-boot/boot.log | grep -a "sin servir\|HOSTREFUSED\|REFUSED\|falló\|panicked\|Error\|READY\|Done\|Listo" | grep -v "^SITE\|^UNSUPPORTED\|mongodb" | sort -u | head -12 | cut -c1-260
