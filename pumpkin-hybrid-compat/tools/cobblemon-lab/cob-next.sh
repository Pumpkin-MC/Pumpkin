#!/usr/bin/env bash
# Host build and Cobblemon boot with every trace, until the SERVER_DATA reload ends. Run it through heatguard.sh.
M=@LAB@; cd $M
bash dfu/build-compat.sh > build-compat.log 2>&1; grep -a "^error" -A6 build-compat.log | head -20 | grep . && exit 1; grep -aq Finished build-compat.log || { echo "build-compat sin terminar"; exit 1; }
bash build-host.sh > build-host.log 2>&1; grep -a "^error" -A6 build-host.log | head -20 | grep . && exit 1; grep -aq Finished build-host.log || { echo "build-host sin terminar"; exit 1; }
rm -f cob-boot/boot.log bot.out
CASTS=1 CALLS=${CALLS-} KEEP=1 LENIENT=$LENIENT WAIT=${WAIT:-1500} bash cob-boot.sh > cob-boot.out 2>&1 & job=$!
while kill -0 $job 2>/dev/null; do grep -aq "oyentes procesados\|INITFAILED" cob-boot/boot.log 2>/dev/null && { [[ -n $BOT ]] && { until grep -aq "FABRIC_EXPERIMENT_READY\|INITFAILED" $M/cob-boot/boot.log; do sleep 2; done; eval "timeout ${BOT_TIMEOUT:-400} python3 $M/bot.py 25621 $BOT" > $M/bot.out 2>&1; }; sleep ${AFTER:-3}; pkill -x cooking-pot-wor; for i in {1..40}; do pgrep -x cooking-pot-wor >/dev/null || break; sleep 1; done; pkill -9 -x cooking-pot-wor; break; }; sleep 3; done; wait $job
B=cob-boot/boot.log
grep -a 'Loaded [0-9]* \|Recarga SERVER\|^REFUSED\|INITFAILED\|^UNSITE' $B | grep -av 'Loaded 1 \|embedded' | cut -c1-230 | tail -30
grep -a '^HOSTREFUSED' $B | sort | uniq -c | sort -rn | cut -c1-200 | head -40
for S in $(grep -a '^REFUSED\|INITFAILED' $B | grep -o 'SITE [0-9]*' | awk '{print $2}' | sort -u | grep -v '^0$'); do grep -a "^SITE $S " cob-boot/compile-trace.log $B | head -1 | cut -c1-420; done
