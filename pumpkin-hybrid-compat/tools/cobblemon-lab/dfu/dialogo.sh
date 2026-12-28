#!/usr/bin/env bash
# Rebuilds without ThinLTO between units (once, all of it), times a real change, then the 40-minute game.
M=@LAB@; cd $M; : > heat.log
bash heatguard.sh bash dfu/tc-raw.sh --lib > dfu/tc-raw.out 2>&1; grep 'Finished\|test result\|panicked\|FAILED' dfu/tc-raw.out; grep -q 'test result: ok' dfu/tc-raw.out || exit 1
build() { s=$SECONDS; JOBS=$1 MEM=11G bash heatguard.sh bash build-host.sh --bin cooking-pot-world-test --profile perf > dfu/perf.out 2>&1; echo "perf con $1 trabajos: $((SECONDS - s)) s"; grep -a 'Finished\|^error' -A9 dfu/perf.out | head -30; grep -q Finished dfu/perf.out; }
build 1 || exit 1
# The same change as a real one: a function of the compiler and one of the host, in their own comments' place.
H=wt/pumpkin-hybrid-compat; F=$H/src/aot/general_heap.rs; G=$H/tests/experiments/cooking-pot-world/src/server_mixins/living.rs
cp -p $F dfu/heap.bak; cp -p $G dfu/living.bak
printf '\n#[inline(never)]\npub fn medida(at: usize) -> usize {\n    std::hint::black_box(at) + 1\n}\n' >> $F
printf '\n#[inline(never)]\npub(super) fn medida(at: usize) -> usize {\n    std::hint::black_box(at) + 1\n}\n' >> $G
build 3; cp -p dfu/heap.bak $F; cp -p dfu/living.bak $G
build 3 || exit 1
SOLO=1 E=larga T=3800 W=6000 bash dfu/variantes.sh dialogo
B=dfu/boot-res-dialogo.log; grep -a '^COLLECT' $B | cut -c1-140
for n in exacta dialogo; do echo $n; awk '{print $3}' dfu/memoria-$n.out | awk '{a[NR]=$1} END{for(i=10;i<=NR;i+=10){s=0;for(j=i-9;j<=i;j++)s+=a[j];printf "%d ",s/10} print ""}'; tail -1 dfu/memoria-$n.out; done
