#!/usr/bin/env bash
# Host tests, debug host, then save, restart and return.
M=@LAB@; cd $M
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error\|^warning: unused' dfu/th.out | cut -c1-240 | head -40; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1 || { grep -A14 '^error' dfu/bh.out | head -40; exit 1; }
for t in guarda vuelve; do bash heatguard.sh bash dfu/uno.sh $t; done
grep -a '^POKEMON\|^MENU\|^CONTENIDO' dfu/bot-vuelve.out | cut -c1-120 | head -12; grep -a 'HOSTREFUSED\|terminó con' dfu/boot-vuelve.log | sort | uniq -c; echo FIN
