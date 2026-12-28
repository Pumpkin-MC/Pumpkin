#!/usr/bin/env bash
# What a boot with the bot left: payloads, failures and refusals, once each.
B=@LAB@/cob-boot/boot.log
[[ $(stat -c %s $B) -lt 600000000 ]] || { echo "boot.log enorme: $(stat -c %s $B)"; grep -a panicked $B | head -3; exit; }
grep -a '^PAYLOAD ' $B | sort | uniq -c | sort -k3 | cut -c1-150 | head -${1:-60}
echo ---; grep -av '^SITE\|^UNS' $B | grep -a 'falló\|terminó con\|no se pudo\|FAILED\|panicked\|lanzó' | sed 's/\x1b\[[0-9;]*m//g; s/^[0-9:]* *\(WARN\|ERROR\) //; s/x: -\?[0-9]*, y: -\?[0-9]*/x,y/' | sort | uniq -c | sort -rn | cut -c1-330 | head -30
echo ---; grep -a '^REFUSED\|^HOSTREFUSED' $B | grep -av '\[2m' | sort | uniq -c | sort -rn | cut -c1-260 | head -40
for S in $(grep -a '^REFUSED' $B | grep -o 'SITE [0-9]*' | awk '{print $2}' | sort -u | grep -v '^0$'); do grep -a "^SITE $S " cob-boot/compile-trace.log $B | head -1 | cut -c1-420; done
echo ---; grep -v '^registro\|^dinámicos' @LAB@/bot.out | cut -c1-${2:-700} | tail -25
