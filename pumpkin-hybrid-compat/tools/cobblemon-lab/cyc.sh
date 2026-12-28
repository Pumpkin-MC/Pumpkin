#!/usr/bin/env bash
# One cycle's wait and summary; a failed build shows its errors and not the last boot's log.
cd @LAB@
OUT=$(SKIP_DATA= SKIP_MIXINS= timeout 585 bash quick.sh wait)
head -1 <<< "$OUT"
grep -q 'EN CURSO' <<< "$OUT" && { echo EN CURSO; exit; }
if grep -q '^error' cob-wait.out; then grep -A14 '^error' cob-wait.out | cut -c1-240 | head -120; exit; fi
grep -a '^PERMANENT\|^LOCK' cob-boot/boot.log; bash sum.sh ${1:-0} ${2:-240}
