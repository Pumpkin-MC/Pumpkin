#!/usr/bin/env bash
# Resident memory (MiB) and CPU seconds of the running host every 30 s: the newest one, as a first boot compiles in another.
while :; do
  p=$(pgrep -xn cooking-pot-wor) && read -r _ r _ < /proc/$p/statm && (( r > 51200 )) || { sleep 3; continue; }
  read -r -a s < /proc/$p/stat || continue
  split=$(awk '/^[0-9a-f]+-[0-9a-f]+ /{k=$6=="[heap]"?"heap":$6==""?"anon":"files"} /^Rss/{t[k]+=$2; if(k=="anon"&&$2>m){m=$2}} /^AnonHuge/{h+=$2} END{printf "heap %d, anon %d (mayor %d), ficheros %d, páginas grandes %d",t["heap"]/1024,t["anon"]/1024,m/1024,t["files"]/1024,h/1024}' /proc/$p/smaps)
  (( r > ${M0:-0} * 9 / 10 )) && { cp -f --no-preserve=all /proc/$p/smaps dfu/smaps.out; M0=$r; }
  echo "$(date +%T) $p $((r * 4 / 1024)) MiB [$split], CPU $(( (s[13] + s[14]) / 100 )) s"; sleep 30
done 2>/dev/null
