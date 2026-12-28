#!/usr/bin/env bash
# One iteration on host-only changes: build host (detached unit), boot Cobblemon with the cached module, next stop.
M=@LOCAL@/claude-mv
rm -f $M/cob-run.out; systemd-run --user --unit=cob-run-$(date +%H%M%S) --collect -q -E WAIT=${WAIT:-600} ${CASTS:+-E CASTS=1} ${ENTER:+-E ENTER=1} bash $M/cob-run.sh
until grep -q "^FIN" $M/cob-run.out 2>/dev/null; do sleep 10; done
grep -v "mongodb\|^    Finished\|^CALL" $M/cob-run.out | cut -c1-260
grep -a "^CALL" $M/cob-boot/boot.log | tail -${N:-4} | cut -c1-200
