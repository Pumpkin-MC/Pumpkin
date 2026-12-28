#!/usr/bin/env bash
# Runs a command while logging CPU heat and free memory to heat.log (synced, so it survives a crash).
# At 82 °C it pauses the heavy processes until 65 °C; at 93 °C or under 2 GiB available it stops them.
M=@LAB@
heavy() { for p in cooking-pot-wor pumpkin-hybrid- rustc; do pkill "$1" -x $p; done; }
"$@" & job=$!; paused=
trap 'heavy -CONT' EXIT
while kill -0 $job 2>/dev/null; do
  # Not `sensors`: it also asks the NVMe drive for its log page, which hung the controller (22 and 23 Dec 2026).
  t=$(( $(cat /sys/devices/platform/coretemp.0/hwmon/hwmon*/temp1_input) / 1000 ))
  a=$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo)
  echo "$(date +%T) ${t}C ${a}M $paused" >> $M/heat.log; sync $M/heat.log
  if (( ${t:-99} >= 93 || a < 2048 )); then
    echo "PARADO ${t}C ${a}M" | tee -a $M/heat.log
    heavy -KILL; pkill -x cargo; pkill -P $job; kill $job; break
  elif (( t >= 82 )); then heavy -STOP; paused=pausa
  elif [[ -n $paused ]] && (( t <= 65 )); then heavy -CONT; paused=
  fi
  sleep 1
done
wait $job
