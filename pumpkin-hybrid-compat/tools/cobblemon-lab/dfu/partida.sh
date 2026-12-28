#!/usr/bin/env bash
# Tests, builds and the 40-minute game "turnos" (bounded turns for terrain threads; collections go on among runs).
M=@LAB@; cd $M; : > heat.log; V=$1
s=$SECONDS; bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1
echo "pruebas: $((SECONDS-s)) s"; grep -A9 '^error' dfu/tc-raw.out | cut -c1-180 | head -50; grep 'test result\|panicked\|FAILED' dfu/tc-raw.out
grep -q 'test result: ok' dfu/tc-raw.out || exit 1
s=$SECONDS; JOBS=3 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1; echo "servidor: $((SECONDS-s)) s"
grep -a '^error' -A9 dfu/perf.out | head -30; grep -q Finished dfu/perf.out || exit 1
bash heatguard.sh bash test-host.sh --bin cooking-pot-world-test > dfu/th.out 2>&1; grep "test result\|FAILED\|panicked\|^error" -A6 dfu/th.out | head -40; grep -q "test result: ok" dfu/th.out || exit 1
SOLO=1 E=larga T=3800 W=6000 bash dfu/variantes.sh $V
B=dfu/boot-res-$V.log
echo "--- gemas y terreno"; grep -a '^SLOW' $B | awk '{split($2,a,"("); n[a[1]]++; t[a[1]]+=$(NF-1); if($(NF-1)>m[a[1]])m[a[1]]=$(NF-1)} END{for(k in n)print t[k]" ms",n[k]"x","max "m[k],k}' | sort -rn | head -12
grep -a '^RUNS' $B | awk '{print $5,$0}' | sort -rn | head -4 | cut -c1-110; grep -a '^LOCK' $B | tail -1
echo "tardanzas: $(grep -ac "Can't keep up" $B)"; grep -a 'la copia no\|no se pudo\|estado [0-9]' $B | cut -c1-160 | sort | uniq -c | sort -rn | head
echo "--- limpiezas"; grep -a '^COLLECT [0-9]' $B | awk 'NR%8==0' | cut -c1-110; grep -a '^MALLOC' $B | awk 'NR%8==0'
for n in ${ANTES:-turnos} $V; do echo $n; awk '{print $3}' dfu/memoria-$n.out | awk '{a[NR]=$1} END{for(i=10;i<=NR;i+=10){s=0;for(j=i-9;j<=i;j++)s+=a[j];printf "%d ",s/10} print ""}'; tail -1 dfu/memoria-$n.out; done
awk '/^[0-9a-f]+-/{k=($6==""?"anon":$6); if($6 ~ /^\//){n=split($6,a,"/"); k=a[n]} w=substr($2,2,1)} /^(Rss|Private_Dirty|Private_Clean):/{t[k" "$1]+=$2} END{for(x in t) if(t[x]>8192) printf "%d MiB %s\n",t[x]/1024,x}' dfu/smaps.out | sort -rn | head -20
