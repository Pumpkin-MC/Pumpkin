#!/usr/bin/env bash
# Tests and builds once, then the 20-minute Cobblemon game once per variant NAME, each kept as *-res-NAME.
M=@LAB@; cd $M; : > heat.log
if [[ -z "$SOLO" ]]; then
bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep -A9 '^error' dfu/tc-raw.out | cut -c1-200 | head -60; grep 'test result\|FAILED\|panicked' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
bash heatguard.sh bash build-compat.sh > dfu/bc.out 2>&1 || { tail -20 dfu/bc.out; exit 1; }
JOBS=3 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1 || { grep -A14 '^error' dfu/perf.out | head -50; exit 1; }
fi
E=${E:-resistencia}; for v in "$@"; do name=$v
  echo "######## $name"; rm -f dfu/memoria.out dfu/perfil-$E.txt
  SOLO=1 PERF=1 PERFIL_DE=1 T=${T:-1400} W=${W:-4000} CADA=8 N=0 bash dfu/ligero.sh $E > dfu/medida-$name.out 2>&1
  cp dfu/memoria.out dfu/memoria-$name.out; cp dfu/perfil-$E.txt dfu/perfil-res-$name.txt; cp dfu/boot-$E.log dfu/boot-res-$name.log; cp cob-boot/profile.txt dfu/muestras-$name.txt
  grep -a 'REFUSED\|EXCEPT\|estado [0-9]\|panicked\|PARADO\|atrasos\|^LOCK\|^RECLAIM' dfu/medida-$name.out | cut -c1-200
  grep -a '^COLLECT [0-9]\|^ARENA [0-9]* MiB in' dfu/boot-res-$name.log | cut -c1-150 | tail -4
  echo "recogidas: $(sed -n '/READY/,$p' dfu/boot-res-$name.log | grep -a '^COLLECT [0-9]' | awk '{n++; t+=$2; if($2>m)m=$2; a=substr($4,2); u+=a; if(a+0>x)x=a+0} END{print n" en juego, espera total media "int(t/n)" ms, max "m"; de una vez media "int(u/n)", max "x" ms"}')"; grep -a '^FOUND' dfu/boot-res-$name.log | tail -3 | cut -c1-160; grep -ac 'COLLECT: ' dfu/boot-res-$name.log
  tail -24 dfu/memoria-$name.out | awk '{n++; t+=$3; if(!l||$3<l)l=$3; if($3>m)m=$3; c=$0} END{print "ultimas "n" muestras: "l"-"m" MiB, media "int(t/n); print c}'
done; date +%T
