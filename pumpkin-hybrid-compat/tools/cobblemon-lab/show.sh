#!/usr/bin/env bash
# Waits for the cycle and shows what refused, what the bot saw after the first spawn, and the server's log since then.
cd @LAB@; bash cyc.sh > dfu/cyc.out; /usr/bin/grep -av 'MachineCharge' dfu/cyc.out | sed -n '1,/^POKEMON\|^> /p' | cut -c1-250 | head -40
n=$(/usr/bin/grep -n 'pokespawn\|!place' bot.out | head -1 | cut -d: -f1); [ -n "$n" ] && sed -n "$n,\$p" bot.out | /usr/bin/grep -av 'MachineCharge' | cut -c1-230 | /usr/bin/grep -av '^paquetes\|^canales\|^dinám' | head -${1:-90}
n=$(/usr/bin/grep -an 'executed command /give Bot' cob-boot/boot.log | head -1| cut -d: -f1); [ -n "$n" ] && sed -n "$n,\$p" cob-boot/boot.log | /usr/bin/grep -av 'sin objeto del mod\|PAQUETE\|INFO\|^ARENA\|^ANTES\|unvalidated_play_sound\|^SLOW\|^Mixins del' | cut -c1-260 | uniq -c | head -${2:-80}; true
