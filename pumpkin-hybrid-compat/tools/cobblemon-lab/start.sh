#!/usr/bin/env bash
# Builds the host and, when it builds, starts a cycle: BOT="60 '/cmd'" bash start.sh
cd @LAB@; : > heat.log
JOBS=2 timeout ${LIMIT:-570} bash heatguard.sh bash build-host.sh > dfu/bh.out 2>&1
grep -q 'Finished' dfu/bh.out || { grep -A14 '^error' dfu/bh.out | cut -c1-240 | head -120; tail -2 dfu/bh.out; exit 1; }
SKIP_DATA= SKIP_MIXINS= timeout 15 bash quick.sh | grep 'YA HAY' || echo INICIADO
