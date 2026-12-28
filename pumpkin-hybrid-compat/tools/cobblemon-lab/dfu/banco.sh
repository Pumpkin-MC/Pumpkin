#!/usr/bin/env bash
# Chunk generation on 12 threads: MODO n = system, z = zeroing frees, u = mmap from 256 KiB, a = 4 heaps, m = mimalloc.
M=@LAB@; cd $M; : > heat.log
FEATURES=--features=wide-block-state-ids,mimalloc JOBS=1 MEM=11G bash heatguard.sh bash build-host.sh --example memoria --profile perf > dfu/banco-build.out 2>&1 || { grep -A12 '^error' dfu/banco-build.out | head -60; tail -3 dfu/banco-build.out; exit 1; }
for r in 1 2 3; do for m in n z u a zua m; do MODO=$m systemd-run --user --scope -q -p CPUQuota=${CPU:-170%} -p CPUQuotaPeriodSec=20ms -p MemoryMax=4G -p MemorySwapMax=0 nice target-host/perf/examples/memoria; done; done | sort -s -k1,1
date +%T
