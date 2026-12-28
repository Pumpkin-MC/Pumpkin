#!/usr/bin/env bash
# The travelling game (T seconds) with jemalloc tuned to give pages back, against the last ones.
cd @LAB@; : > heat.log; rm -f dfu/smaps.out
export JEMALLOC=${JEMALLOC:-narenas:4,background_thread:true,dirty_decay_ms:1000,muzzy_decay_ms:0}
SOLO=1 E=larga T=${T:-1700} W=5000 bash dfu/variantes.sh ${1:-jemalloc}
for n in compactos plantillas ${1:-jemalloc}; do echo "$n $(awk '{print $3}' dfu/memoria-$n.out | awk '{a[NR]=$1} END{for(i=5;i<=NR&&i<=70;i+=5){s=0;for(j=i-4;j<=i;j++)s+=a[j];printf "%d ",s/5} print ""}')"; awk 'NR==60' dfu/memoria-$n.out; done
grep -c jemalloc dfu/smaps.out; grep -ac "Can't keep up" dfu/boot-res-${1:-jemalloc}.log
