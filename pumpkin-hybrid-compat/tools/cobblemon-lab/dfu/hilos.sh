#!/usr/bin/env bash
# Which threads of rustc run (state R), sampled 5 times a second while it lives, every 15 s a summary.
until p=$(pgrep -xn rustc); do sleep 0.2; done; s=$SECONDS
while p=$(pgrep -xn rustc) || { sleep 3; p=$(pgrep -xn rustc); }; do
  for i in $(seq 75); do for t in /proc/$p/task/*; do read -r st < <(sed -E 's/^[0-9]+ \((.*)\) (.).*/\2 \1/' $t/stat); [[ $st == [RD]* ]] && echo "${st%% *} $(sed -E 's/[0-9]+$//; s/\..*//' <<< "${st#* }")"; done; sleep 0.2; done 2>/dev/null | sort | uniq -c | sort -rn | head -4 | tr '\n' ';'
  echo " a los $((SECONDS - s)) s"
done
