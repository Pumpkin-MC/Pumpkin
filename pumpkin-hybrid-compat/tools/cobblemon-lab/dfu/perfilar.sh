#!/usr/bin/env bash
# Who holds the server's memory in the travelling game: jemalloc's heap profile of the perf host after T seconds.
M=@LAB@; cd $M; : > heat.log
grep -n 'PERFIL' cob-boot.sh | head; mkdir -p dfu/perfil; rm -f dfu/perfil/h.*.heap
export HOST_BIN=$M/target-host/perf/cooking-pot-world-test
bash dfu/memoria.sh > dfu/memoria.out & log=$!
PERFIL=1 BOT_TIMEOUT=${T:-1500} WAIT=4000 bash heatguard.sh bash dfu/uno.sh larga; kill $log 2>/dev/null
cp dfu/memoria.out dfu/memoria-perfil.out; awk 'NR%6==0' dfu/memoria.out
ls dfu/perfil/*.heap | wc -l; f=$(ls -t dfu/perfil/*.heap | sed -n 3p)
p="systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0 nice jeprof"
$p --text --inuse_space $HOST_BIN $f 2>/dev/null > dfu/jeprof-plano.txt; $p --text --cum --inuse_space $HOST_BIN $f 2>/dev/null > dfu/jeprof-suma.txt
head -40 dfu/jeprof-plano.txt | cut -c1-200; echo; head -130 dfu/jeprof-suma.txt | cut -c1-200; date +%T
