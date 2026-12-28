#!/usr/bin/env bash
# The endurance game without mods: sin-mods.sh oficial|nuestro. Same seed, view, commands and caps; the console moves the client.
M=@LAB@; L=@LOCAL@; cd $M; N=$1; I=$M/base-$N; PORT=25631
rm -rf "${I:?}"; mkdir -p $I/mods $I/plugins; bash $L/claude-tools/memguard.sh 8 || exit 1
sed -e 's/^online_mode = true/online_mode = false/; s/^encryption = true/encryption = false/; s/0\.0\.0\.0:25565/127.0.0.1:'$PORT'/; s/^address = "0\.0\.0\.0:/address = "127.0.0.1:/' cob-boot/pumpkin.toml |
  awk '/^\[/{s=$0} s=="[telemetry]"||s=="[update_checker]"||s=="[networking.bedrock]"{sub(/^enabled = true/,"enabled = false")} {print}' > $I/pumpkin.toml
[[ -z "$MCA" ]] || python3 - $I/pumpkin.toml <<<'import sys,re;p=sys.argv[1];t=open(p).read();n=t.replace("type = \"pump\"","type = \"anvil\"");assert n!=t;open(p,"w").write(n)'
rm -f $I/in; mkfifo $I/in; exec 7<>$I/in
if [[ $N == oficial ]]; then CMD=($M/target-oficial/perf/pumpkin); ES=pumpkin; READY='Started server\|You can now connect\|Server is now running'
else CMD=($M/target-compat/iter/pumpkin-hybrid-compat run-content-aot $I ${HOST:-$M/target-host/perf/cooking-pot-world-test} $PORT); ES=$(basename ${HOST:-cooking-pot-world-test} | cut -c1-15); READY=FABRIC_EXPERIMENT_READY; fi
[[ -z "$PERFIL" ]] || export MUESTREO=$ES:$M/dfu/muestreo-$N.txt LD_PRELOAD=$M/dfu/muestreo.so
( cd $I && exec systemd-run --user --scope -q -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 nice "${CMD[@]}" < in > server.log 2>&1 7>&- ) & job=$!; unset LD_PRELOAD
for i in {1..150}; do grep -aq "$READY" $I/server.log && break; kill -0 $job 2>/dev/null || break; sleep 1; done
grep -aq "$READY" $I/server.log || { echo "no arrancó"; tail -20 $I/server.log; echo stop >&7; exit 1; }
p=$(pgrep -xn $ES); look() { read -r -a s < /proc/$p/stat; echo "$(date +%T) $1: $(awk '/^VmRSS/{r=$2} /^VmHWM/{h=$2} /^RssFile/{f=$2} END{printf "%d MiB (máximo %d, ficheros %d)", r/1024, h/1024, f/1024}' /proc/$p/status), CPU $(( (s[13]+s[14])/100 )) s"; }
sleep 5; look "vacío"
timeout 900 python3 bot263.py $PORT ${T:-680} ${PROTO:?} > $I/bot.out 2>&1 & bot=$!
sleep 40; echo "time set day" >&7; echo "gamerule spawn_mobs false" >&7; sleep 60; look "un jugador"; sleep 60; look "quieto 2 min"
x=300; z=-200; for n in $(seq ${VIAJES:-9}); do echo "tp Bot $x 120 $z" >&7; sleep 52; look "viaje $n"; kill -0 $bot 2>/dev/null || { echo "el cliente se fue"; break; }; x=$((x+300)); z=$((-z)); done
kill $bot; sleep 30; look "sin jugador"; echo stop >&7; for i in {1..60}; do kill -0 $p 2>/dev/null || break; sleep 1; done; kill -0 $p 2>/dev/null && kill $p; wait $job
grep -a 'overloaded\|panicked\|ERROR' $I/server.log | cut -c1-160 | sort | uniq -c | head -5; tail -2 $I/bot.out | cut -c1-200; grep -c '^EN ' $I/bot.out
