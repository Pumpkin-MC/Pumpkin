#!/usr/bin/env bash
# Runs cob-next.sh under heatguard.sh and shows its result once.
cd @LAB@; : > heat.log
LENIENT=${LENIENT-1} bash heatguard.sh bash cob-next.sh 2>&1 | grep -v 'UNSITE.*rs:' | cut -c1-420 | grep -v 'Wistensu\|function(s)\|environment(s)\|server scripts\| moves\| abilities\|behaviours\| marks'
grep -a '^HOSTREFUSED' -B8 cob-boot/boot.log | cut -c1-160 | head -30; grep -a 'panicked\|JavaScript (' -A2 cob-boot/boot.log | cut -c1-400 | head -8; grep PARADO heat.log; true
