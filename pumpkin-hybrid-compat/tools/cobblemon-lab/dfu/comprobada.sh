#!/usr/bin/env bash
# The heap tests, then builds (timed) and the 40-minute game with the checked collections.
M=@LAB@; cd $M
bash heatguard.sh bash dfu/tc-raw.sh --lib general_heap > dfu/tc-raw.out 2>&1; grep 'test result\|panicked' -A3 dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
timeout 1500 bash dfu/pulso.sh > dfu/pulso2.out 2>&1 &
s=$SECONDS; JOBS=3 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1; echo "perf: $((SECONDS - s)) s"; grep -a 'Finished\|^error' -A9 dfu/perf.out | head -40
cut -c1-140 dfu/pulso2.out | tail -40
grep -q Finished dfu/perf.out || exit 1
E=larga T=3800 W=6000 bash dfu/variantes.sh comprobada
B=dfu/boot-res-comprobada.log; grep -a '^COLLECT' $B | cut -c1-140
for n in exacta comprobada; do echo $n; awk '{print $3}' dfu/memoria-$n.out | awk '{a[NR]=$1} END{for(i=10;i<=NR;i+=10){s=0;for(j=i-9;j<=i;j++)s+=a[j];printf "%d ",s/10} print ""}'; tail -1 dfu/memoria-$n.out; done
