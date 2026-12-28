#!/usr/bin/env bash
# Runs the codec test with the compiler trace; prints the refusal and DataFixerUpper's gaps.
M=@LAB@; L=@LOCAL@; O=$M/dfu/last.log
export PATH=$L/java25/bin:$PATH PUMPKIN_JAVA=$L/java25/bin/java PUMPKIN_AOT_TRACE=1 PUMPKIN_AOT_TRACE_CASTS=1
cd $M/Pumpkin/pumpkin-hybrid-compat
for t in $(find -L $M/target-compat/iter/build/pumpkin-hybrid-compat -type f -perm -u+x -name 'pumpkin_hybrid_compat-*' -printf '%T@ %p\n' | sort -rn | awk '{print $2}'); do "$t" --list 2>/dev/null | /usr/bin/grep -q compiles_dataf || continue; timeout 100 "$t" compiles_datafix --nocapture > $O 2>&1; break; done
/usr/bin/grep -aE 'REFUSED|left:|panicked|test result' $O | cut -c1-300
S=$(/usr/bin/grep -a REFUSED $O | /usr/bin/grep -o 'SITE [0-9]*' | tail -1); /usr/bin/grep -a "^$S " $O | cut -c1-400
/usr/bin/grep -a ^UNSUPPORTED $O | /usr/bin/grep -avE ': (Checkcast|New)\(' | cut -c13-330 | head -${1:-40}
