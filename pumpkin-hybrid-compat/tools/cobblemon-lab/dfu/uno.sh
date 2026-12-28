#!/usr/bin/env bash
# One scenario on the host already built. `vuelve` keeps the world the one before it left.
cd @LAB@
export LIMIT=${LIMIT:-2400} SKIP_DATA= SKIP_MIXINS=
for t in "$@"; do
  rm -f dfu/bot-$t.out dfu/boot-$t.log; export BOT="$(cat bot-$t.args)"; [[ $t == vuelve* ]] && export SAME_WORLD=1 || unset SAME_WORLD; HOST_BIN=${HOST_BIN:-$PWD/target-host/debug/cooking-pot-world-test} bash quick.sh > /dev/null
  while pgrep -f cob-wait.sh >/dev/null; do sleep 5; done
  cp bot.out dfu/bot-$t.out; cp cob-boot/boot.log dfu/boot-$t.log; echo "== $t"
  grep -a 'HOSTREFUSED\|fuera del contrato\|terminó con\|falló\|panicked\|sus formas' cob-boot/boot.log | sed 's/^.*WARN[^ ]* //' | sort | uniq -c | sort -rn | cut -c1-230 | head -30
done
