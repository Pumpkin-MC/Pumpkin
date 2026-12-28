#!/usr/bin/env bash
# bisect-vn.sh <commit>: builds the launcher and host of <commit> (export of the worktree's repo) and runs Villager Names.
L=@LOCAL@; M=$L/claude-mv; C=$1; X=$M/bisect-src
rm -rf $X; mkdir -p $X; (cd $M/wt && git archive $C pumpkin-hybrid-compat | tar -x -C $X)
rsync -a --delete --checksum --exclude=target --exclude=.aot-cache --exclude=Cargo.lock $X/pumpkin-hybrid-compat/ $M/Pumpkin/pumpkin-hybrid-compat/
find $M/Pumpkin/pumpkin-hybrid-compat -type f -exec touch {} +
export PATH=$L/cargo/bin:$L/java25/bin:$PATH CARGO_HOME=$L/cargo RUSTUP_HOME=$L/rustup PUMPKIN_JAVA=$L/java25/bin/java CARGO_BUILD_JOBS=3
bash $L/claude-tools/memguard.sh 8 || exit 1
systemd-run --user --scope -q -p MemoryMax=9G -p MemorySwapMax=0 nice cargo +1.100.0 build --profile iter -p pumpkin-hybrid-compat --manifest-path $M/Pumpkin/pumpkin-hybrid-compat/Cargo.toml --target-dir $M/target-bisect-compat 2>&1 | grep -E "^error" -A5 | head
systemd-run --user --scope -q -p MemoryMax=9G -p MemorySwapMax=0 nice cargo +1.100.0 build --manifest-path $M/Pumpkin/pumpkin-hybrid-compat/tests/experiments/cooking-pot-world/Cargo.toml --target-dir $M/target-host 2>&1 | grep -E "^error" -A5 | head
B=$X/pumpkin-hybrid-compat/benchmarks; T=$L/claude-vn.trial; cd $B; rm -rf $T/pumpkin
MODS=$T/mods HOST_BIN=$M/target-host/debug/cooking-pot-world-test COMPAT_BIN=$M/target-bisect-compat/iter/pumpkin-hybrid-compat timeout 600 systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0 python3 villager_names.py pumpkin $T $L > $T/run-$C.out 2>&1
echo "$C: $(python3 villager_names.py compare $T $L 2>&1 | tail -1 | cut -c1-120)"
