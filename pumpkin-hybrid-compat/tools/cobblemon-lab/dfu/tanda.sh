#!/usr/bin/env bash
# Host tests, then each bot scenario named, one after the other. DATA=1 also runs pumpkin-data's block tests.
cd @LAB@
: > heat.log; bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep -A14 '^error' dfu/th.out | cut -c1-240 | head -90; grep 'test result\|FAILED\|panicked' dfu/th.out; grep -q 'test result: ok' dfu/th.out || exit 1
[[ -z "$DATA" ]] || { bash heatguard.sh bash dfu/test-data.sh block_registry > dfu/td.out 2>&1; grep -A14 '^error' dfu/td.out | cut -c1-200 | head -40; grep 'test result\|FAILED\|panicked' dfu/td.out; }
export LIMIT=2400 SKIP_DATA= SKIP_MIXINS=; first=1
for t in "$@"; do
  export BOT="$(cat bot-$t.args)"
  if [[ -n "$first" ]]; then bash start.sh; first=; else HOST_BIN=$PWD/target-host/debug/cooking-pot-world-test bash quick.sh > /dev/null; fi
  while pgrep -f cob-wait.sh >/dev/null; do sleep 5; done
  cp bot.out dfu/bot-$t.out; cp cob-boot/boot.log dfu/boot-$t.log; echo "== $t"
  grep -a 'HOSTREFUSED\|fuera del contrato\|terminó con\|falló\|panicked\|ticks aleatorios\|sus formas' cob-boot/boot.log | sed 's/^.*WARN[^ ]* //' | sort | uniq -c | sort -rn | cut -c1-230 | head -${LINES_MAX:-30}
done
tail -1 heat.log; date +%T
