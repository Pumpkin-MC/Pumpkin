---
name: pumpkin-mob-parity
description: Port a Pumpkin mob to vanilla parity from its "[TRACKER] Mob Vanilla Parity" issue, or write that tracker first. Use when asked to fix, port or bring a mob in line with vanilla, to write a mob tracker, or to work out what to tick on a tracker after a merge.
---

# Pumpkin mob parity

Read `AGENTS.md` (the Mob AI and entity islands section applies directly), the Mob AI section of `CONTRIBUTING.md`, and the `pumpkin-contributing` skill first. This skill adds the workflow for mob ports: tracker, staged port, self review, play test, handover, and tracker updates after merge.

If the person you work for says something different, do what they say. Agents never open PRs, never comment on GitHub and never edit issues.

## 1. Tracker

Each mob has, or should have, a tracker issue titled `[TRACKER] Mob Vanilla Parity: <Mob>`. Find it:

```sh
gh issue list --repo Pumpkin-MC/Pumpkin --search "[TRACKER] Mob Vanilla Parity in:title <Mob>" --state all
```

If there is none, or you were asked for one, write it from the vanilla source and current `upstream/master` in the format in `references/tracker-format.md`, save it as a file and hand it over. A human posts it.

The tracker is the checklist. Every open item is work. Re-check every ticked item against current `master`, because trackers go stale.

## 2. Context before code

- Open PRs and issues touching the mob or the shared code it needs. Read overlapping diffs and report the overlap; let the human decide what to drop.
- The current Pumpkin implementation of the mob, and the closest mob that already got a parity port (same family, same kind of movement, same AI style). Follow its wiring.
- The shared bases that already exist for this kind of mob (animal, water creature, fish, schooling, bucketable, variants, breeding, wandering, tamable). Reuse them before writing anything.

## 3. Vanilla source

Read the whole chain, not just the mob class:

- The mob class and every superclass method it overrides or relies on: ticking, AI step, spawn finalisation, despawn rules, leashing, interaction, damage, breeding, NBT read and write, synced data.
- Every goal or brain behaviour, sensor, move and look control and navigation it uses, including constructor arguments and what the base class later does with fields they set.
- Spawn placement rules, entity type settings, spawn egg and bucket items, the loot table, and the item classes whose interaction paths touch this mob.

Parity means the same observable outcome: ordering, side effects, events, packets, persistence. A different Pumpkin structure is fine when the result is the same.

## 4. Plan stages

Split the port into ordered stages that each compile, pass fmt and clippy, and can be play tested and reverted on their own. A split that has worked well:

1. Base state: synced data, NBT, despawn and persistence, spawn rules, XP, sounds, leash.
2. Movement: navigation, path costs, move and look control, travel, fluid behaviour.
3. AI: goals or brain with exact priorities and flags, group logic, spawn group data, breeding.
4. Interactions: items, buckets, shearing, feeding, with their plugin events.

Shared code changes go in the stage that first needs them. If a shared fix changes other mobs, either do it and list every affected caller, or leave it and record the gap. Never fork a private copy of shared behaviour for one mob.

Scope: a port changes the mob plus the shared code this mob cannot be correct without. Gaps in other systems you hit along the way (enchantments, block sounds, difficulty rules, chunk loading, ray casts, generic explosions) are real but go in separate PRs, and you list them in the report. If the diff reaches many files outside the mob, split it before handover.

When several ports run in parallel, shared prerequisites go in their own PR first. Do not make the same shared change in two branches; they will conflict and reviewers will ask which one is right.

Commits: conventional subject with a scope, no body, no trailers. One commit per stage. Fold later fixes into the stage they belong to while the branch is still unpublished.

## 5. Implementation checklist

- **Goals:** same priority, control flags, start and stop conditions, cooldowns, chances and target ordering as vanilla. Remove Pumpkin goals for the mob that vanilla does not have.
- **Stop and movement-stop semantics:** match vanilla `stop()` and `stopInPlace()` exactly. Do not clear fields that vanilla intentionally retains on `stop()` (such as a target already recorded in visited memory), and port full movement stops (zeroing `xxa`/`yya`/speed and horizontal velocity, not only `navigator.stop()`) so waiting mobs do not drift.
- **Islands:** every new or changed goal implements `tick_reach` correctly or returns `None`. Only return `true` from `has_audited_tick()` after auditing all goals, Brain behaviour, and custom tick paths against `audited_reach`, including mid-tick attribute or speed changes that can raise speed after `audited_reach` runs. When in doubt, keep the safe default (`false`). No broad entity links.
- **Behaviour vanilla defines on a base class** goes on the shared Pumpkin type, not copied per species.
- **Synced data:** a custom data tracker init keeps everything the default sends.
- **NBT:** every key with vanilla's type and read default, normalised the way vanilla's codec does. Reset fields to their vanilla read default when keys are absent, and do not re-call sub-helpers (such as `write_tamable_nbt` / `read_tamable_nbt`) that the blanket `Mob` NBT impl already invokes. Loading never fires plugin events or sounds. Generic entity keys stay in generic code.
- **Variants:** use the generated variant data, pick in spawn finalisation, inherit when breeding, apply from spawn egg and bucket components.
- **Babies:** bred offspring are babies on the client too, age up, and inherit what vanilla passes.
- **Riding, passengers and mounts:** keep `can_add_passenger` checks out of forced mount paths (`force = true`: jockeys, `/ride`). Distinguish player vs non-player passengers for dismount poses when vanilla does. When generalising mount hooks (jump, inventory screen), keep horse-specific plugin events (such as `HorseJumpEvent`) scoped to horses. Check Pumpkin's `client_controlled` / `move_vehicle` flow before porting player-ridden movement into `travel()`, because `tick_movement` skips `travel()` while a player controls the mount.
- **Initial rotation on spawn/conversion:** set both `head_yaw` and `body_yaw` where vanilla sets `yHeadRot` and `yBodyRot`; Java clients compute body rotation locally so a missing `body_yaw` looks fine in Java but breaks server body control and Bedrock spawn packets.
- **Plugin events:** fire the existing event for each action at the same point other callers do, and honour cancellation. Track state so a cancelled state-change event does not refire every tick.
- **Brain and target plumbing:**
  - Use the shared Brain effect queue (`BrainTick::defer`, `defer_with_update`, `defer_target_change`) and `use_brain_attack_target` (pre-initialising the Brain in `new()` where needed) rather than sending packets, playing sounds, dealing damage, or mutating targets inline under the Brain lock. Guard deferred branches before boxing so no-op ticks do not allocate.
  - Verify every memory checked by an activity condition or behaviour is registered in the Brain's memory list; an unregistered memory silently prevents that activity from ever starting.
  - If wiring seems to need a per-mob queue, deferral or sync step, stop: either it works already, or the gap is shared and needs one fix for every brain mob.
- **Sounds and game events:** vanilla category, volume, pitch formula and silence checks.
- **Loot** through the loot table, never hand-built drops.
- **Interactions** go through the item's own handler when it already does the right thing; the mob must not swallow it. For bucketed or bottled food, check `Animal::use_player_item` so empty containers are returned across adult, baby and breeding paths.
- **Values** come from `pumpkin-data`. Java `static final` constants stay as named Rust constants with the Java name.
- **Comments:** only for a real quirk. No doc line per ported method.

## 6. Validate

```sh
cargo fmt --check
cargo clippy -p pumpkin-core --all-targets --all-features
cargo nextest run -p pumpkin-core --no-tests=pass
typos
```

Run fmt and clippy on every stage commit, not only the tip. Add any other crate you touched.

Boot test with a debug build from a scratch directory outside the repo, feeding console commands through stdin. Summon the mob in every situation your change touches (land, water, baby, each variant), let it tick, stop the server and read the log. Entities only tick near a player, so behaviour checks need a bot or a human client.

When something behaves oddly, prove the cause with temporary `tracing` first, and remove it before committing.

## 7. Self review

Run the four passes from `pumpkin-contributing` (additions, deletions, blast radius, maintainer) on the whole branch. For mob ports pay extra attention to:

- Shared goals, navigation, spawn and despawn rules, and bucket or item helpers you changed: list every other mob that uses them and what changes.
- New fields on shared entity types: every write and reset path.
- Helpers that fire events or sync data: every caller, including NBT load and spawning.
- Species checks or private copies that slipped into shared code.
- Every file outside the mob's own module: can this mob be correct without that change? If yes, move it out.
- Every place your port behaves differently from the Java, including ones added for plugins or locking: remove it, or name it in the description.

Anything noticed and not fixed goes in the report.

## 8. Report

1. Commits and files touched.
2. Per stage: what was ported, what was adapted, what was checked against vanilla and what was taken on trust, and where vanilla won over existing Pumpkin code.
3. Tracker status per item: done, partial or open, with a reason for each open one.
4. Java constants kept, with their Java class.
5. Other mobs and callers whose behaviour changed.
6. Validation results, with the output of any failure.
7. A play-test checklist per stage in "do X, expect Y" form, including survival and creative where it matters, and exactly what to record.
8. Overlapping PRs and pre-existing gaps found on the way.
9. What was not verified.

## 9. Handover

After the human play tests:

- PR title such as `feat(entity): vanilla parity for <mob>`.
- Description per `.github/PULL_REQUEST_TEMPLATE.md` and `AGENTS.md`, including the disclosure line, heading markers and an empty `Capture:` line. Plain prose that stands on its own; the Testing section says briefly what was tested and what was not. Claim only what the human actually tested.
- Tell the human directly: play test with the checklist, attach the recording, open the PR themselves, keep the disclosure line.

After merge, when asked what to tick on the tracker, follow "After a PR merges" in `references/tracker-format.md`.
