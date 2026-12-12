---
name: pumpkin-block-parity
description: Implement or fix block behaviour in Pumpkin to match vanilla: placement and survival rules, shape and neighbour updates, ticks, interactions, redstone, block entities and drops. Use when adding a block, porting a block class, fixing a block bug, or reviewing a block PR.
---

# Pumpkin block parity

Read `AGENTS.md` and the `pumpkin-contributing` skill first. This skill adds what is specific to blocks.

## Before you start

- Find the vanilla block class and its whole superclass chain. Block behaviour is spread across many small overrides (placement, survival, shape updates, ticks, use, removal, entity contact), and a port that covers only the method from the bug report is usually half done.
- Find the Pumpkin counterpart of each vanilla override on `BlockBehaviour` (in `block/mod.rs`) and check where Pumpkin calls it. The names differ from vanilla and some hooks run from more paths than their name suggests.
- Look at the closest existing block in Pumpkin with similar behaviour and follow its registration and structure (`AGENTS.md` lists where blocks and block entities are wired up).
- Check whether the block already shares an implementation with others (a block family, a tag-driven behaviour, a shared helper). Extend that instead of adding a separate block.

## Data first

- Block properties, states, shapes, tags, hardness, loot tables and sounds come from `pumpkin-data`. Do not hardcode them.
- Use the tags and properties vanilla checks. Survival and placement rules in vanilla are usually a support shape or a tag, and a hand-written list of block types always misses members.
- If vanilla reads a block property that Pumpkin does not extract yet, add it to the Extractor (an access widener or reflection reaches private block settings) and generate it. Hardcode it as a named constant only when the value has stayed the same for years and only a few blocks set it, and say so in the PR.
- State properties are generated per block family. Use the generated property types instead of decoding state ids by hand.

## Placement and survival

- Port the placement state and the survival check separately, the way vanilla does. Placement decides the initial state; survival decides whether the block can stay. Check whether vanilla branches on clicking a replaceable block (`!context.replacingClickedOnBlock()`, mapped to `OnPlaceArgs::replacing` / `BlockIsReplacing` in Pumpkin) when computing facing or half.
- Survival checks are not only used at placement. The same check usually runs again when a neighbour changes, where the surrounding blocks (including the block itself) are different. Make sure the check is correct in both situations.
- Support rules compare against the support shape of the neighbouring face. Use Pumpkin's face and center support helpers rather than listing block types.
- Replacement rules (what a placed block, a fluid or a bucket may replace) follow vanilla's replaceable and solidity checks, not a list of exceptions.
- Guard neighbour reads across chunk boundaries with `has_chunks_at` when an air result would trigger breaking, spreading or spawning, because `World::get_block_state` returns air for unloaded chunks.

## Updates and flags

- Shape updates and neighbour updates are different mechanisms in vanilla. Port each to the matching Pumpkin hook, and keep the order vanilla uses when both happen.
- Vanilla's `affectNeighborsAfterRemoval` (comparator updates and cleanup on any removal: player break, explosion, tool transform, `/setblock`) maps to `on_state_replaced`, not `broken()` (which only runs when a player breaks the block).
- `BlockFlags` values do not match vanilla's bit values one to one. Translate vanilla's flags by meaning, not by number. Getting a flag wrong silently changes drops, neighbour updates or client sync.
- Scheduled ticks and random ticks are separate. Keep the delays vanilla uses, and reschedule where vanilla reschedules, including after an action that can be cancelled.
- When a removal or replacement can be cancelled by a plugin event, make sure the block stays consistent afterwards: no half-finished state, no lost scheduled tick.

## Interactions

- Use with an item and use without an item are separate paths in vanilla. Check which one the behaviour belongs to, and what the return value means for whether the item is used afterwards.
- If the item side already handles the interaction (buckets, shears, dyes, bone meal), do not duplicate it in the block.
- Stats, game events, sounds and item damage happen at specific points in vanilla. Keep them at those points, and do not count them twice when the shared interaction code already does.
- When a block opens a container or screen, reuse the shared screen-opening helper so locks, stats and viewer tracking stay consistent across the block family.

## Redstone and moving blocks

- Redstone power, comparator output and observers depend on exact update order. Port the update calls in vanilla's order and test chains, not single blocks.
- Pistons move block states and block entities with special flags. Check that your block behaves correctly when moved, including drops and block entity data.

## Block entities

- Follow the existing block entity pattern for registration, ticking and NBT. The base already writes the id and position; write only your own fields.
- Read NBT the way vanilla's codecs do: accept every form vanilla writes and every numeric type, and reset optional fields to their vanilla defaults when absent.
- Containers fire the existing inventory and drop events. Keep viewer counts, comparator output and chunk dirty marking in sync with inventory changes.
- Client-visible block entity data goes through the block entity update packet, not only through saving.

## Entities and blocks

- Entity contact hooks (inside, stepping on, falling on, after-fall movement) are separate in vanilla. Port each to its own hook, and check that it applies to every entity type vanilla applies it to, players included.
- Behaviour that moves entities may also be simulated by the client. Check the client side before adding server packets.

## Drops

- Drops come from the loot table with the correct context (tool, explosion, entity). Do not build drop stacks by hand.
- Check silk touch, fortune, explosion decay and the "no drops" flags through the same loot and flag paths every other block uses.

## Testing

- Most block behaviour needs a world. Use the game test or bot harness, or a boot test with console commands, rather than unit tests.
- Run every new or modified GameTest with `--verify` (all four rotations), unless the behaviour depends on orientation, in which case document why.
- Test the block next to the neighbours that interact with it: support blocks being removed, neighbour updates, pistons, redstone, fluids, and the same block placed twice in a row.
- Play test anything visible: placement, shapes, particles, sounds, animations, and redstone timing.

## Review

Run the four passes from `pumpkin-contributing`. For blocks, pay extra attention to:

- Every place the changed hook is called from, not just placement.
- Shared helpers for support, replacement or flags: every other block that uses them.
- Tags or properties replaced by hand lists.
- Flags translated by number instead of meaning.
