#!/usr/bin/env bash
# Backtrace of the codec test's crash.
M=@LAB@; L=@LOCAL@
export PATH=$L/java25/bin:$PATH PUMPKIN_JAVA=$L/java25/bin/java PUMPKIN_AOT_TRACE=1 PUMPKIN_AOT_TRACE_CASTS=1
cd $M/Pumpkin/pumpkin-hybrid-compat
for t in $(find -L $M/target-compat/iter/build/pumpkin-hybrid-compat -type f -perm -u+x -name 'pumpkin_hybrid_compat-*' -printf '%T@ %p\n' | sort -rn | awk '{print $2}'); do "$t" --list 2>/dev/null | /usr/bin/grep -q compiles_dataf && break; done
timeout 200 gdb -batch -ex 'set follow-fork-mode parent' -ex 'handle SIGCHLD nostop' -ex run -ex 'bt 14' -ex 'info registers rdi rsi rax rip rcx rdx' -ex 'x/6i $rip-12' --args "$t" compiles_datafix --nocapture 2>&1 | /usr/bin/grep -aE '^#|^r|=>|SIG' | cut -c1-260 | tail -40
