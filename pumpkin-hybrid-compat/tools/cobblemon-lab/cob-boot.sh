#!/usr/bin/env bash
# Boots Cobblemon 1.8.4 (1.21.1) on Pumpkin without its mixins (diagnostic), lists what stops it.
# env WAIT (seconds before `stop`), KEEP=1 keeps the instance (and its compiled cache).
L=@LOCAL@; M=$L/claude-mv; I=$M/cob-boot
[[ -n "$KEEP" ]] || { rm -rf "${I:?}"; mkdir -p $I/mods $I/plugins; cp $L/claude-cobblemon/mods/{Cobblemon-fabric-1.8.4+1.21.1,fabric-api-0.116.17+1.21.1}.jar $I/mods/; printf 'seed = "20261119"\n' > $I/pumpkin.toml; }
[[ -n "$SAME_WORLD" ]] || rm -rf $I/world
bash $L/claude-tools/memguard.sh 9 || exit 1
# MEDIR=1: no traces, which cost more than the calls they name; only the sampled profile and the arena report.
TRACES="-E PUMPKIN_AOT_TRACE=1 -E PUMPKIN_AOT_TRACE_ARENA=1"; [[ -z "$MEDIR" ]] || TRACES="-E PUMPKIN_AOT_TRACE_ARENA=1" CASTS= CALLS=
boot() {
systemctl --user reset-failed cob-boot.scope 2> /dev/null # one the memory cap killed keeps its name
cat $M/target-host/debug/cooking-pot-world-test > /dev/null # a cold disk outlasts the 5 s the host has to answer
cd $I && timeout $(( ${WAIT:-2400} + 300 )) systemd-run --user --scope -q --unit=cob-boot ${TRACES} -E PUMPKIN_AOT_PROFILE=$I/profile.txt ${SLOTS:+-E PUMPKIN_AOT_PROFILE_SLOTS=1} ${SKIP_MIXINS:+-E PUMPKIN_AOT_SKIP_MIXINS=1} ${SKIP_DATA:+-E PUMPKIN_AOT_SKIP_DATA=1} ${LENIENT:+-E PUMPKIN_AOT_LENIENT=1} ${POISON:+-E PUMPKIN_AOT_POISON=1} ${PERFIL:+-E LD_PRELOAD=/usr/lib/libjemalloc.so.2 -E "MALLOC_CONF=prof:true,lg_prof_sample:19,lg_prof_interval:31,prof_prefix:$M/dfu/perfil/h"} ${JEMALLOC:+-E LD_PRELOAD=/usr/lib/libjemalloc.so.2 -E "MALLOC_CONF=$JEMALLOC"} ${PLACED:+-E PUMPKIN_FEATURES=1} ${CALLS:+-E "PUMPKIN_AOT_TRACE_CALLS=$CALLS"} ${CASTS:+-E PUMPKIN_AOT_TRACE_CASTS=1} ${PATHS:+-E "PUMPKIN_AOT_TRACE_PATHS=$PATHS"} ${ENTER:+-E PUMPKIN_AOT_TRACE_ENTER=1} -p CPUQuota=170% -p CPUQuotaPeriodSec=20ms -p MemoryMax=8G -p MemorySwapMax=0 nice $M/target-compat/iter/pumpkin-hybrid-compat run-content-aot $I ${HOST_BIN:-$M/target-host/debug/cooking-pot-world-test} 25621 > boot.log 2>&1 < <(sleep ${WAIT:-2400}; echo stop; sleep 60)
}
boot; code=$?
echo "exit=$code"
grep -aE 'READY|sin servir|falló|^Error|Error:|REFUSED|panicked|instancia de Minecraft' boot.log | sed 's/^.*WARN[^ ]* //' | cut -c1-250 | sort | uniq -c | sort -rn | head -40
# A boot that compiled keeps its trace: the SITE lines a later cached boot's REFUSED points to.
grep -aqm1 "^FN \|^SITE " $I/boot.log && grep -a "^FN \|^HELPER \|^CLASS \|^SITE \|^UNSITE \|^UNINITIALIZABLE \|^REJECTED \|^UNSUPPORTED " $I/boot.log > $I/compile-trace.log
