#!/usr/bin/env bash
# What a build waits for: every 10 s, the crates being compiled, CPUs used, throttled time and IO/memory pressure of their cgroup. Ends when the build does.
until p=$(pgrep -xn rustc); do sleep 1; done
G=/sys/fs/cgroup$(cut -d: -f3 /proc/$p/cgroup); pu=; miss=0
while (( miss < 6 )); do
  [ -d $G ] || { p=$(pgrep -xn rustc) && G=/sys/fs/cgroup$(cut -d: -f3 /proc/$p/cgroup) && pu= || { ((miss++)); sleep 5; continue; }; }; miss=0
  u=$(awk '/^usage_usec/{print $2}' $G/cpu.stat); t=$(awk '/^throttled_usec/{print $2}' $G/cpu.stat)
  io=$(awk -F'total=' '/some/{print $2}' $G/io.pressure); mem=$(( $(cat $G/memory.current) >> 20 ))
  c=$(for q in $(pgrep -x rustc); do tr '\0' ' ' < /proc/$q/cmdline | grep -oE 'crate-name [a-z_0-9]+' | cut -d' ' -f2; done | sort -u | tr '\n' ',')
  [[ -n $pu ]] && echo "$(date +%T) cpus $(awk "BEGIN{printf \"%.2f\", ($u-$pu)/1e7}") frenado_s $(awk "BEGIN{printf \"%.1f\", ($t-$pt)/1e6}") espera_disco_s $(awk "BEGIN{printf \"%.1f\", ($io-$pi)/1e6}") mem ${mem}M $c"
  pu=$u pt=$t pi=$io; sleep 10
done 2>/dev/null
