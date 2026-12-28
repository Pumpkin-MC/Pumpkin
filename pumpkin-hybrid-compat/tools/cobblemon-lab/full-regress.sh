#!/usr/bin/env bash
# 26.3 regressions (FJM, AC, XP Tome) then the Gson users (FallingTree, Starter Kit, Flat Savanna), detached.
M=@LOCAL@/claude-mv
{ bash $M/regress-263.sh 2>&1 | tail -8; cat @LOCAL@/claude-xptome.work/components/compare.out; bash $M/gson-regress.sh; grep -v "^  \|^Traceback\|^    \|File \"\|cold {\|warm {" $M/gson-regress.out; echo FIN; } > $M/full-regress.out 2>&1
