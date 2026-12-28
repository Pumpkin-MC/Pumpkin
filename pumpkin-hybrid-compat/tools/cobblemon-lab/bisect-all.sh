#!/usr/bin/env bash
M=@LOCAL@/claude-mv
{ for c in "$@"; do bash $M/bisect-vn.sh $c; done; echo FIN; } > $M/bisect.out 2>&1
