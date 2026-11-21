#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 && ( $# != 2 || $2 != --bundle ) ]]; then
    printf 'Uso: bash tools/build-content-host.sh <directorio nuevo> [--bundle]\n' >&2
    exit 2
fi

tool_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(git -C "$tool_dir" rev-parse --show-toplevel)
source_revision=$(git -C "$repo" rev-parse HEAD)
checkout=$(realpath -m -- "$1")
upstream=f38758a8654f891d66e15b30423951f1398da06e
compat="$checkout/pumpkin-hybrid-compat"
fixture="$compat/tests/experiments/cooking-pot-world"
target=$(realpath -m -- "${CARGO_TARGET_DIR:-$fixture/target}")
build_options=()
if [[ $# == 2 ]]; then
    build_options+=(--release)
fi

if ! git -C "$repo" cat-file -e "$upstream^{commit}" 2>/dev/null; then
    git -C "$repo" fetch --no-tags --no-write-fetch-head https://github.com/Pumpkin-MC/Pumpkin.git "$upstream" >&2
fi
git -C "$repo" worktree add --detach "$checkout" "$upstream" >&2
git -C "$repo" archive "$source_revision" pumpkin-hybrid-compat | tar -x -C "$checkout"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/upstream-f38758a86.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-macros.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-structure-templates.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-carvers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-placed-features.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-geodes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-tree-size.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-ore-replacements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-named-vegetation.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-simple-random.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-biased-heights.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-template-features.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-resources.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-structures.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-place-template-rotation.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-data-command-sources.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-execute-store-score.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-shared-scoreboard.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/host-test-fixtures.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-end-gateway-chunk-loading.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-forceload-tickets.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-forced-chunk-entities.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-returns.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-return-run.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-cursor.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-chunk-wait.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-execute-loaded.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-command-block-resume.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-command-minecart-resume.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-command-block-cadence.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-surface-rule-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-vanilla-carvers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-configured-feature-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-spring-features.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-aquifers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-spline-order.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-custom-stat-scoreboard.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-scoreboard-persistence.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-score-components.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-storage-components.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-shared-dimension-types.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-player-death-scoreboard.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-operator-command-guards.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-player-abilities-load.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-entity-item-commands.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-item-component-predicates.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-enchant-randomly-loot.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-crafting-recipes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-timeline-registries.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-mushroom-trees.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-concentric-rings.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dimension-origin.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-liquid-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-bed-rules.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-flat-structures.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-ore-vein-material.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-surface-conditions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-execute-as-world-transition.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-command-storage-persistence.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-live-entity-selectors.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-dynamic-recipe-book.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-advancement-recipe-rewards.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-crafting-recipe-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-item-tags.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-furnace-recipes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-campfire-recipes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-styled-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-cooking-recipe-order.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-recipe-ingredient-matching.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-stonecutting-recipes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-structure-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-position-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-custom-data-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-function-advancement-rewards.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dimension-change-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-attack-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-kill-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-container-loot-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-tick-progress-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-inventory-location-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-stepping-on-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-block-light-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-sleep-consume-advancements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-damage-types.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dialogs.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-item-modifiers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-named-predicates.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-predicate-looking-at.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-filament-blocks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-filament-items.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-filament-shared-states.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-block-tick-extension.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-item-stack-empty-components.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-visuals.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-containers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-seats.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-atomic-block-replacement.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-parts.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-container-options.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/dynamic-entity-types.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-entity-factory.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-structure-tags.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/java-container-loot.patch"
# Regenerate item components before the other generators bootstrap the vanilla datapack.
cargo +1.100.0 run --locked --manifest-path "$checkout/Cargo.toml" --target-dir "$target" \
    -p pumpkin-codegen -- item >&2
cargo +1.100.0 run --locked --manifest-path "$checkout/Cargo.toml" --target-dir "$target" \
    -p pumpkin-codegen -- structures dimension recipes loot_table entity_type >&2
cp -- "$compat/Cargo.lock" "$fixture/Cargo.lock"
cargo +1.100.0 build "${build_options[@]}" --manifest-path "$fixture/Cargo.toml" --target-dir "$target" >&2
if [[ $# == 1 ]]; then
    printf '%s\n' "$target/debug/cooking-pot-world-test"
    exit 0
fi

# Cargo reconciles the local crate dependencies with the patched engine.
cargo +1.100.0 build --release -p pumpkin-hybrid-compat \
    --manifest-path "$compat/Cargo.toml" --target-dir "$target" >&2
name="pumpkin-hybrid-linux-$(uname -m)"
stage=$(mktemp -d "$checkout/.bundle.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
bundle="$stage/$name"
mkdir -- "$bundle"
install -s -m 755 -- "$target/release/cooking-pot-world-test" "$bundle/pumpkin-hybrid-content-host"
install -s -m 755 -- "$target/release/pumpkin-hybrid-compat" "$bundle/pumpkin-hybrid-compat"
install -m 644 -- "$tool_dir/../docs/hybrid/BUNDLE.md" "$bundle/README.md"
git -C "$repo" show "$source_revision:LICENSE" > "$bundle/LICENSE"
printf 'Pumpkin Hybrid %s\nPumpkin %s\n' "$source_revision" "$upstream" > "$bundle/BUILD-INFO"
tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
mv -- "$stage/$name.tar.gz" "$checkout/$name.tar.gz"
printf '%s\n' "$checkout/$name.tar.gz"
