cd @LAB@
bash dfu/codecs.sh > dfu/codecs.out 2>&1 || { tail -20 dfu/codecs.out; exit 1; }
bash heatguard.sh bash dfu/uno.sh sueltas > dfu/uno.out 2>&1; cat dfu/uno.out; bash dfu/ver.sh
for f in habitat sueltas; do echo "== $f"; grep -a '^CALL .*\(HostLevel.po\|distSqr\|PoiManager\)' dfu/boot-$f.log | sort | uniq -c | sort -rn | head -12; done
grep -a 'onExplosionHit' cob-boot/compile-trace.log | cut -c1-200 | head
