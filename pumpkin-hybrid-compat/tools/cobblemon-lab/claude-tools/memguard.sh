#!/usr/bin/env bash
# memguard.sh [GiB] [seconds]: waits until the machine has GiB (default 6) available, or fails.
# The machine has 15 GiB and the user may be running Minecraft: never start heavy work without room.
need=${1:-6}; wait=${2:-120}
for ((t = 0; t <= wait; t += 5)); do
  avail=$(awk '/MemAvailable/ {printf "%d", $2 / 1048576}' /proc/meminfo)
  [ "$avail" -ge "$need" ] && exit 0
  sleep 5
done
echo "memguard: solo ${avail} GiB disponibles, se necesitan ${need}; no se lanza nada" >&2
exit 1
