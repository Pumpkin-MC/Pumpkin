#!/usr/bin/env bash
# The four cases: 1.21.1 instance, plain 26.3, 26.3 with content mods, mixed mods.
L=@LOCAL@; M=$L/claude-mv; cd $M
export COMPAT_BIN=$M/target-compat/iter/pumpkin-hybrid-compat HOST_BIN=$M/target-host/debug/cooking-pot-world-test JOIN_WAIT=${JOIN_WAIT:-180}
run() { local t=$1; shift; rm -rf $M/$t; mkdir -p $M/$t; bash $L/claude-tools/memguard.sh 7 || exit 1
  timeout 1500 systemd-run --user --scope -q -p MemoryMax=8G -p MemorySwapMax=0 env "$@" python3 mv.py $M/$t 1.21.1 26.3 > $M/$t/run.out 2>&1
  echo "== $t ($*)"; grep -E '^(1.21.1|26.3) ' $M/$t/run.out | cut -c1-400; tail -2 $M/$t/run.out | grep -v '^1.21.1\|^26.3' ; }
case ${1:-all} in
  t2|all) run t2 MODS=$M/probe-1211/mods CMDS="function mvprobe:hello" EXPECT=MVPROBE ;;&
  t1|all) run t1 MODS= ;;&
  t3|all) run t3 MODS=$L/claude-xptome.work/client/mods ;;&
  t4|all) mkdir -p $M/mixed; cp $M/probe-1211/mods/*.jar $L/claude-xptome.work/client/mods/*.jar $M/mixed/; run t4 MODS=$M/mixed ;;
esac
