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
upstream=554e72167765108b7bdeac70b96b36148a6d943e
# Upstream's Java multi-version translator, which the host links natively.
multiversion=949075e53084f491f892d54b023ede2dc0991708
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
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-declared-items.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-block-tick-extension.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-visuals.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-containers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-seats.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-atomic-block-replacement.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-parts.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-decoration-container-options.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/dynamic-entity-types.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-entity-factory.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-entity-projection.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-entity-interaction.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-entity-collision.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-resource-pack-delivery.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-vault-loot.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-entity-type-tags.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-structure-tags.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-trim-patterns.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-biome-respawn-rules.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-biome-celestial-attributes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-datapack-huge-mushrooms.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-constant-placement-height.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-height-relative-to-sea-level.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-axis-limits.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-inline-jigsaw-processors.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-gravity.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dimension-day-timeline.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-tall-dimensions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-legacy-gradient-seeds.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-loot-component-functions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-exploration-maps.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-fall-distance.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-flying-stable-destination.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-entity-path-accuracy.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-goal-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-item-behaviours.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-template-waterlogging.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dimension-infiniburn.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-execute-store-data.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-template-item-projection.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-recipe-display-projection.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/filament-mannequin-metadata.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-unloaded-chunk-biome.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-execute-data-count.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-biome-height-clamp.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-synchronous-dimension-teleport.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-structure-reference-order.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-jigsaw-world-limits.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-item-predicate-count.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-sky-light-edge-occlusion.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-function-parse-cache.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-world-portal-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dimension-fixer.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-world-portal-horizontal.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-snbt-number-format.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-fixed-biome-feature-order.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-flat-biome-features.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-tall-world-bottom.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-tree-features.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-item-command-feedback.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-item-entity-name.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-structure-spawn-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-fossil-processors.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-pool-feature-lists.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-structure-overrides.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-loot-level-enchant.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-enchantment-damage-requirements.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-dynamic-enchantments.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-snbt-quoting.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-loot-modifier-keys.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-template-block-renames.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-enchantment-attributes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-post-attack.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-location-effects.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-tick-immunity.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-hit-block.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-conditions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-active-check.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-enchantment-entity-scores.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-environment-attribute-check.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-villager-trade-selection.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-villager-trade-modifiers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-villager-trade-data.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-translate-fallback.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-advancement-kill-conditions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-advancement-role-conditions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-advancement-item-location.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-advancement-triggers.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-item-modifier-functions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jar-data-registries.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-worldgen-codec-forms.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-builtin-transmute-recipes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-datapack-loot-and-components.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-loot-codegen-functions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-random-sequence-persistence.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-wandering-trader-trade-sets.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-container-loot-fill.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jar-entity-enchantment-tag-sync.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-block-blob-feature.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-datapack-noise-threshold-provider.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-lake-and-biome-attributes.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-content-registration.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-server-mixin-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-structure-generators.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-ore-growth-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-repurposed-structures.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-large-ore-deposits-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-forgeendertech-hooks.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-stop-destroy-after-abort.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/neoforge-entity-join-hook.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-player-equipment-nbt.patch"
# The registry sync's channel and payloads are the host's: 1.21.1's are not 26.3's.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-registry-sync-versions.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/vanilla-empty-template-pool.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/fabric-jigsaw-element-filter.patch"
# A mod component of the mod's own codec, kept as the NBT it writes.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-component-data.patch"
# And read back from the wire by the mod's stream codec, as for a client of another version.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-component-read.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-brewing.patch"
# A mod item another is put on in an inventory, as bait on a fishing rod.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-item-click.patch"
# Containers in the chunk a player leaves from keep what changed since the last save.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/block-entities-of-leaving-player.patch"
# One block entity type for several blocks, as a mod's or NeoForge's register them.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/dynamic-block-entity-shared-type.patch"
# Optional 32-bit BlockStateId storage gated by `pumpkin-data/wide-block-state-ids` (off by default);
# updates block_state/block_registry/client_states/generated/block, chunk palette/format, protocol
# block updates, and core world/player/entity raw state sites for upstream rebases.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/wide-block-state-ids.patch"
# The biomes, features and spawns of an older version the instance is.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/version-content.patch"
# The recipe book also of recipes whose types only a mod has, and of older clients.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-recipe-book.patch"
# Which structures reach into a chunk, for the mods that ask.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-structure-queries.patch"
# What a mod's item asks of a sign, and its block of an explosion.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-engine-access.patch"
# The occupants of a hive that are no bees, which their mod lets out.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-hive-occupants.patch"
# The loot tables of mods in every container, and their own predicates.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-loot.patch"
# The shapes a mod's block class gives each of its states.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-block-shapes.patch"
# The mob effects mods register, which the engine ticks and saves as its own.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-effects.patch"
# The items mods make compostable after registering them.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-compostables.patch"
# The dispenser behaviours mods register.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/mod-dispensers.patch"
# Tag checks look at the runtime tags only of registries that have some.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/tag-lookup-fast-path.patch"
# The blocks of a structure template share their states.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/template-shared-states.patch"
git -C "$checkout" apply "$compat/docs/hybrid/experiments/template-shared-nbt.patch"
# The host may bound how many templates stay read.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/template-cache-limit.patch"
# Chunks read half generated keep their palettes until something uses them.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/packed-proto-chunks.patch"
# The properties of a mod's own blocks, in commands.
git -C "$checkout" apply "$compat/docs/hybrid/experiments/dynamic-block-custom-properties.patch"
# Upstream's WASM plugin host, over the types the series changed (the recipe book packet's
# constructor, a team's optional colour).
git -C "$checkout" apply "$compat/docs/hybrid/experiments/pumpkin-wasm-host-compat.patch"
# Clients from 1.7.2 to 26.2. Its build script reads Mojang's older server jars (downloads, or
# PUMPKIN_MINECRAFT_JAR_DIR) and runs the pre-1.19.4 data generators with Java 17 or later.
git init -q "$checkout/pumpkin-java-multiversion"
git -C "$checkout/pumpkin-java-multiversion" fetch -q --depth 1 \
    https://github.com/Pumpkin-MC/pumpkin-java-multiversion.git "$multiversion" >&2
git -C "$checkout/pumpkin-java-multiversion" checkout -q --detach FETCH_HEAD
git -C "$checkout/pumpkin-java-multiversion" apply \
    "$compat/docs/hybrid/experiments/pumpkin-java-multiversion-native.patch"
# Regenerate item components before the other generators bootstrap the vanilla datapack.
cargo +1.100.0 run --locked --manifest-path "$checkout/Cargo.toml" --target-dir "$target" \
    -p pumpkin-codegen -- item >&2
cargo +1.100.0 run --locked --manifest-path "$checkout/Cargo.toml" --target-dir "$target" \
    -p pumpkin-codegen -- structures dimension recipes entity_type >&2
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
install -m 644 -- "$tool_dir/pumpkin-hybrid.service" "$bundle/pumpkin-hybrid.service"
git -C "$repo" show "$source_revision:LICENSE" > "$bundle/LICENSE"
printf 'Pumpkin Hybrid %s\nPumpkin %s\n' "$source_revision" "$upstream" > "$bundle/BUILD-INFO"
tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
mv -- "$stage/$name.tar.gz" "$checkout/$name.tar.gz"
printf '%s\n' "$checkout/$name.tar.gz"
