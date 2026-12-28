#!/usr/bin/env bash
# Scenarios on the real Fabric 1.21.1 server, under the caps of ours: bash dfu/real.sh ESCENARIO...
# T: seconds the bot may take. XMX: Java heap. Leaves dfu/real-ESCENARIO.{bot,log,mem}.
M=@LAB@; L=@LOCAL@
I=$M/fabric-1211; U=fab-1211; cd $M
pgrep -x cooking-pot-wor > /dev/null && { echo "nuestro servidor está en marcha"; exit 1; }
[[ -f $I/eula.txt ]] || exit 1
for e in "$@"; do
  [[ $e == vuelve* ]] || rm -rf "${I:?}/world"
  bash $L/claude-tools/memguard.sh 9 || exit 1
  systemctl --user reset-failed $U.scope 2> /dev/null; rm -f $I/console.log $I/in; mkfifo $I/in
  ( cd $I; exec systemd-run --user --scope -q --unit=$U -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 \
    nice $M/java21-dl/jre/bin/java -Xmx${XMX:-3G} -jar fabric-server-launch.jar nogui <> in > console.log 2>&1 ) & job=$!
  # Heat (as heatguard.sh: never `sensors`), and memory and CPU every 30 s.
  ( n=0; paused=; while sleep 1; do
      t=$(( $(cat /sys/devices/platform/coretemp.0/hwmon/hwmon*/temp1_input) / 1000 )); a=$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo)
      if (( t >= 93 || a < 2048 )); then echo "PARADO ${t}C ${a}M"; systemctl --user kill -s KILL $U.scope; break
      elif (( t >= 82 )); then systemctl --user freeze $U.scope; paused=1; echo "pausa ${t}C"
      elif [[ -n $paused ]] && (( t <= 65 )); then systemctl --user thaw $U.scope; paused=; fi
      (( n++ % 30 )) || { c=/sys/fs/cgroup$(systemctl --user show -p ControlGroup --value $U.scope)
        p=$(grep -lx java $(sed 's|.*|/proc/&/comm|' $c/cgroup.procs) 2>/dev/null | head -1 | cut -d/ -f3)
        [[ -z $p ]] || { r=$(awk '/VmRSS/{print int($2/1024)}' /proc/$p/status); echo "$(date +%T) $p $r MiB, CPU $(awk '/usage_usec/{print int($2/1e6)}' $c/cpu.stat) s"; }; }
    done ) > dfu/real-$e.mem 2>/dev/null & guard=$!
  for i in {1..400}; do grep -aq 'Done (' $I/console.log 2>/dev/null && break; kill -0 $job 2>/dev/null || break; sleep 3; done
  if grep -aq 'Done (' $I/console.log; then
    eval "timeout ${T:-1300} python3 $M/bot.py 25631 $(cat bot-$e.args)" > dfu/real-$e.bot 2>&1
    echo stop > $I/in; for i in {1..60}; do kill -0 $job 2>/dev/null || break; sleep 2; done
  fi
  systemctl --user stop $U.scope 2> /dev/null; kill $guard 2>/dev/null; wait $job 2>/dev/null
  cp $I/console.log dfu/real-$e.log
  echo "== $e: $(grep -a 'Done (' dfu/real-$e.log | sed 's/.*Done/Done/' | cut -c1-40); atrasos $(grep -ac "Can't keep up" dfu/real-$e.log); $(tail -1 dfu/real-$e.mem); errores $(grep -ac '/ERROR\]' dfu/real-$e.log)"
done
