#!/usr/bin/env bash
# Reruns one lib test of the last test-compat.sh build with the compiler trace. Args: test filter, grep pattern.
L=@LOCAL@; M=$L/claude-mv
export PATH=$L/java25/bin:$PATH PUMPKIN_JAVA=$L/java25/bin/java PUMPKIN_AOT_TRACE=1
cd $M/Pumpkin/pumpkin-hybrid-compat || exit 1
for t in $(find -L $M/target-compat/iter/build/pumpkin-hybrid-compat -type f -perm -u+x -name 'pumpkin_hybrid_compat-*' -printf '%T@ %p\n' | sort -rn | awk '{print $2}'); do
  "$t" --list 2>/dev/null | grep -q "$1" || continue
  timeout 60 "$t" "$1" --nocapture 2>&1 | grep -aE "${2:-panicked|left|right|status|test result}" | cut -c1-320 | head -40; exit
done
