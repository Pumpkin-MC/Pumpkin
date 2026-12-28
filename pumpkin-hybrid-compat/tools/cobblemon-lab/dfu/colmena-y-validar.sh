#!/usr/bin/env bash
# The hive fix: its scenario must not fail a cast; then everything before a commit.
M=@LAB@; cd $M; : > heat.log
BOT_TIMEOUT=600 WAIT=2000 bash heatguard.sh bash dfu/uno.sh colmena
grep -a '^error' -A9 build-compat.log build-host.log | head -40
grep -aq 'execute if entity' dfu/bot-colmena.out || { echo 'COLMENA SIN PROBAR'; exit 1; }
echo "fallos: $(grep -ac '^CAST\|terminó con el estado' dfu/boot-colmena.log)"; grep -a -A3 'data get block\|execute if' dfu/bot-colmena.out | grep -a '^>\|CHAT' | cut -c1-330
grep -a '^CAST\|terminó con el estado' dfu/boot-colmena.log | cut -c1-300 | head -5
[ "$(grep -ac '^CAST\|terminó con el estado' dfu/boot-colmena.log)" = 0 ] || exit 1
bash dfu/validar.sh
