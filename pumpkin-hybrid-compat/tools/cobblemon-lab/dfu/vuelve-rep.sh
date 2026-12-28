#!/usr/bin/env bash
# Builds the debug host and repeats leaving and coming back, to catch the refused getUUID.
cd @LAB@; : > heat.log
bash heatguard.sh bash build-compat.sh > dfu/bc.out 2>&1; bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
bash heatguard.sh bash dfu/uno.sh guarda
for i in 1 2 3; do bash heatguard.sh bash dfu/uno.sh vuelve; cp dfu/boot-vuelve.log dfu/boot-vuelve-$i.log; grep -a 'HostEntities.uuidMost' dfu/boot-vuelve.log >/dev/null && { grep -a '^BEFORE\|^ARGUMENT' dfu/boot-vuelve.log | cut -c1-300 | tail -40; break; }; done
grep PARADO heat.log; echo fin
