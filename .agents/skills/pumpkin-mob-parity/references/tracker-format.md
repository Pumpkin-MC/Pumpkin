# Mob parity tracker format

Trackers are GitHub issues on Pumpkin-MC/Pumpkin titled `[TRACKER] Mob Vanilla Parity: <Mob>`, labelled `enhancement`, `mobai` and `entity`, and linked from the umbrella mob parity tracker. Look at an existing complete tracker for the expected level of detail.

Agents never edit or comment on the issue. They hand the text to a human.

## Layout

Keep the headings and their order. A section with nothing to say keeps its heading and says so in one line.

```
Vanilla class: `net.minecraft.world.entity.<package>.<Class>`

## Registration
### Entity and spawn egg
### Spawning (natural rules, structures, spawners, despawn)

## Attributes
### Base attributes
### Baby / variant modifiers

## Data
### Synched entity data
### Variants
### NBT read/write

## AI
### Goals
### Target goals
### Navigation and movement
### Mob-specific logic

## Behaviour
### Combat and damage
### Interactions (feeding, taming, breeding, riding, trading)
### Environment (blocks, weather, conversions)
### Death

## Drops and Experience
### Loot table
### XP

## Sounds and Effects
### Sounds
### Entity events, particles, animations

## Known Gaps
### Missing
### Intentional deviations
```

## Item rules

- One checkbox per observable behaviour, in vanilla terms, with Java names in backticks.
- Put the exact numbers vanilla uses (priorities, speeds, ranges, chances, tick counts, dimensions) in the item, so it can be checked without reopening the Java.
- Name inherited behaviour by the class that owns it, because the fix usually belongs on the shared Pumpkin type.
- Goals: one item per goal registration with priority, class and arguments. Brain mobs: one item per activity and behaviour, with priorities and memories.
- Synced data: one item per accessor with type and default. NBT: one item per key with type and read default.
- Tick an item only after checking it in current `master`. Everything else stays open, including things that "probably work".
- Write vanilla quirks into the item when a port could "fix" them by mistake.
- List client-only behaviour (animations, rendering) but mark it as client side so nobody ports it to the server.
- Behaviour that belongs to an item rather than the entity stays out of the tracker.

## After a PR merges

Items are ticked after merge, not when the PR opens. When asked what to tick, re-read the tracker and current `master` and give the human:

1. Items to tick, grouped by section.
2. Items to leave open, each with one line why.
3. Notes inside items that are now wrong and should be removed.
4. Lines to split when only part is done.
5. Lines to add under Known Gaps: `Missing` for gaps nobody has fixed, `Intentional deviations` for differences kept on purpose.

An item counts as done only when the code is merged and the behaviour was checked, in game or against the vanilla source for things that cannot be seen.
