---
name: pumpkin-item-parity
description: Implement or fix item behaviour in Pumpkin to match vanilla: using items in the air, on blocks and on entities, use durations and cooldowns, consumption, durability, data components, dispensers and stats. Use when adding an item, porting an item class, fixing an item bug, or reviewing an item PR.
---

# Pumpkin item parity

Read `AGENTS.md` and the `pumpkin-contributing` skill first. This skill adds what is specific to items.

## Before you start

- Find the vanilla item class, its superclass chain, and every component the item relies on. In current versions much item behaviour lives in data components (food, consumable, equippable, tool, use cooldown, durability) rather than in the item class.
- Find the Pumpkin counterpart of each vanilla method on `ItemBehaviour` (in `item/mod.rs`) and check where the server calls it: use in the air, use on a block, use on an entity, use ticks, stopping use.
- Look at the closest existing item with similar behaviour and follow its registration and structure.
- Check whether the behaviour is really the item's, the block's or the entity's in vanilla. Using an item on a block often runs the block's interaction first; using it on an entity often runs the entity's interaction first. Put the logic where vanilla puts it.

## Data and components

- Item properties and components come from `pumpkin-data`. Read the component instead of hardcoding stack sizes, durations, cooldowns, food values or tool rules.
- When behaviour depends on a component, check every item that has that component, not only the one in the bug report. Data packs can add the component to other items.
- Use the item tags vanilla checks instead of lists of items.

## Hands, rotation and packets

- Everything that uses an item must know which hand it came from. Read and write the stack in that hand, and test the offhand.
- Use the rotation and positions carried by the use packet, not cached player state that may be older.
- An interaction can arrive for both hands in one click. Follow vanilla's rules for when the second hand still runs.

## Using up and damaging items

- Follow vanilla for when an item is consumed, when durability is used, and what happens in creative mode. Use Pumpkin's shared helpers (`player.damage_held_stack(...)`, not low-level `item_stack.damage_item(...)`) so unbreaking, break effects and stats stay consistent. `damage_held_stack` does not write or sync the hand slot, so write the changed stack back and sync it, or use `damage_item_in_slot` when you want slot sync handled for you.
- When dropping or spawning an item from an entity, use `entity.spawn_at_location(...)` / `spawn_at_location_with_offset(...)` rather than constructing `ItemEntity::new(...)` manually so `ItemSpawnEvent` fires.
- Check the order: vanilla often uses the item before applying the effect, and keeps it used even when a later step is refused.
- Partial results (a stack that only partly fits, a bucket filled while others remain) follow vanilla's exact rules for what is kept, given back or dropped.
- Items that turn into another item (buckets, bottles, bowls) use one shared helper for giving the result, with vanilla's options, instead of a new copy per item. When an entity consumes a bucketed or bottled item (feeding, breeding, taming), also check `Animal::use_player_item` so the empty container is returned on adult, baby and breeding paths.

## Use durations and cooldowns

- Use duration, use ticks and release behaviour come from vanilla's methods and components. Name every duration constant; do not repeat literals.
- Cooldowns apply at the point vanilla applies them, and only when the use actually happens. A failed placement or a refused action must not start a cooldown vanilla would not start.

## Events and stats

- Item use stats, break stats and pickup stats are already counted by shared interaction code in several paths. Check before counting them again.
- Fire the existing plugin events for the action (consume, drop, interact, projectile launch) at the same point other callers do, and honour cancellation before changing the stack.

## Dispensers

- Dispenser behaviour for an item is separate from player use in vanilla, with its own rules and sounds. Port it from the dispenser behaviour class, not by reusing the player path.
- Dispensers act on whatever is in front of them through the same shared hooks vanilla uses (for example a shared interface for every shearable mob), not through a check for one entity type.

## Projectiles

- Thrown and shot items spawn projectiles with vanilla's velocity, inaccuracy and owner. Use the shared projectile setup rather than computing direction by hand.
- Check what the projectile does on hit for every target type, including blocks, players and entities that deflect or ignore projectiles.

## Testing

- Test both hands, survival and creative, and the edge cases of stack size: one item left, a full inventory, a stack that partly fits.
- Use the game test or bot harness for anything that needs a world or a player.
- Play test anything visible: animations, sounds, particles, the hand swing, cooldown overlays.

## Review

Run the four passes from `pumpkin-contributing`. For items, pay extra attention to:

- Every caller of a shared consume, damage, give-result or interaction helper you changed.
- Whether the behaviour belongs to the item, the block or the entity in vanilla.
- Offhand and creative paths.
- Stats or events counted twice.
