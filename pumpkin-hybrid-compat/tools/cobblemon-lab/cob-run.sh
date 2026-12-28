#!/usr/bin/env bash
# Detached run: build launcher and host, boot Cobblemon, summarize into cob-run.out.
M=@LOCAL@/claude-mv
{
bash $M/test-compat.sh 2>&1 | grep -v "test result: ok" | head -3
bash $M/build-host.sh > $M/build-host.log 2>&1 || grep -a "^error" -A6 $M/build-host.log | head
CALLS=1 KEEP=1 WAIT=${WAIT:-1800} timeout 4000 bash $M/cob-boot.sh > $M/cob-boot.out 2>&1
head -5 $M/cob-boot.out | cut -c1-200
grep -a "INITFAILED\|terminó con\|^REFUSED\|HOSTREFUSED\|sin servir" $M/cob-boot/boot.log | head -5 | cut -c1-250
for S in $(grep -a "INITFAILED\|^REFUSED" $M/cob-boot/boot.log | grep -o "SITE [0-9]*" | awk '{print $2}' | head -2); do grep -a "^SITE $S " $M/cob-boot/compile-trace.log | cut -c1-260; done
grep -a "^CALL" $M/cob-boot/boot.log | tail -4 | cut -c1-200
echo FIN
} > $M/cob-run.out 2>&1
