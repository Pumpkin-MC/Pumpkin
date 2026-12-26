---
name: pumpkin-contributing
description: Mandatory baseline rules, common pitfalls, and review checklist for AI agents working in the Pumpkin Minecraft server repo (Pumpkin-MC/Pumpkin). Always load this skill for every Pumpkin task without exception: coding, porting vanilla behaviour, bug fixes, refactors, performance work, merge conflicts, PR reviews, or drafting commit messages and PR descriptions.
---

# Working on Pumpkin

Read `AGENTS.md` at the repo root first, plus the `AGENTS.md` of any directory you work in. This skill extends `AGENTS.md` with the problems maintainers find most often in agent-assisted PRs, the concrete pitfalls where agents get stuck in Pumpkin, and the checks that catch them before a human has to.

If the person you work for tells you something different, do what they say. The exception is in `AGENTS.md`: agents never open pull requests and never post on GitHub.

## Before you start

- Search open PRs and issues for the same area. If another PR already covers part of your change, report the overlap and ask the operator whether to leave that part out or include it anyway.
- Base the branch on current upstream `master`. Leave changes you did not make alone.
- Find the closest existing code that does something similar and follow its structure.
- Get the decompiled vanilla source for the target version and work from it, not from memory or the wiki.

## Fix the cause

Find out why the bug happens before changing anything. Reviewers trace it themselves, and a fix in the wrong place gets rejected even when the symptom goes away.

If the fix adds extra syncing, retries, a special case or a lock to make a symptom disappear, the cause is probably somewhere else. If the issue has more than one cause and you fix only one, say so and do not close the issue.

## Vanilla parity

Parity means the same observable outcome: results, side effects, events, packets, saved data, and ordering where it is visible. A different internal structure is fine, and often better.

- **Read the full vanilla method, never a narrow grep slice.** When inspecting bytecode (`javap`) or decompiled code, trace every local variable slot (`iload`/`dload`/`aload`) back to where it is assigned. A value that looks like a raw packet field in a short snippet is often a post-`move()` residual or a server-computed collision flag.
- **Follow the whole call chain and verify which class runs it.** Port every override in the class hierarchy and every place that later reads what you set. Confirm which subclass actually executes the method: copying a `Player`-only sync or side effect into a shared `LivingEntity` path breaks mobs.
- **Watch what you replace.** A new, more faithful helper can drop a side effect the old one had on the way past, because vanilla does that side effect in a different method.
- **Keep the order.** For every early return, list what already happened before it and compare with where vanilla does each step. Fire events after the checks that can still fail.
- **Do not add behaviour vanilla does not have.** Extra guards, extra state resets on secondary paths, time budgets, wider searches or "safety" checks are all observable. Leave them out unless the PR explains the bug they fix. Review bot suggestions get the same check: a suggested fix that departs from vanilla is wrong even when it looks safer.
- **Copy the exact math and geometric bounds.** Same clamping or lack of it, same random distribution, same bit layout, same float width. For collision or support approximations, match the exact axes and margins vanilla tests instead of inflating every axis.
- **Translate constants.** Flags, enums and levels have Pumpkin equivalents with different values. Look them up instead of pasting Java literals.
- **Know what the client does.** Check client-side branches in vanilla. Do not send what the client already produces from synced data (in vanilla `Level.addParticle` is a no-op on `ServerLevel` while `ServerLevel.sendParticles` broadcasts; sending client-only particles from the server duplicates them), and remember that missing server logic often shows up as a client correction.
- **Do implicit work explicitly.** Vanilla calls can have side effects Pumpkin's equivalents do not (loading chunks, firing updates). Code that depends on them must do them itself.

## Verify Pumpkin API semantics before calling

Pumpkin helpers do not always match the assumptions their names suggest. Check the implementation before relying on one:

- **Trait defaults can be silent no-ops.** Before calling a trait method that has a default implementation (for example `EntityBase::get_gravity`), grep all implementations to confirm the concrete types in scope actually override it instead of silently returning `0.0` or `false`.
- **Unloaded chunks read as air.** `World::get_block_state` returns air for unloaded chunks instead of loading them. Guard with `has_chunks_at` whenever an air result triggers breaking, falling, floating kicks, or spawning.
- **Entity vs LivingEntity methods.** `Entity::is_alive` only checks `!is_removed()` (use `LivingEntity::is_alive` and `death_time == 0` when health or death animation matters). `Entity::set_sprinting` only toggles the synced flag; `LivingEntity::set_sprinting` also applies and removes the sprint speed attribute modifier.
- **High-level wrappers vs low-level calls.** Low-level methods often bypass plugin events, stats, or client sync. Prefer the high-level wrapper: `Player::kick` over `JavaClient::try_kick` (`PlayerKickEvent`), `player.damage_held_stack(...)` (or `damage_item_in_slot(...)` when you also want slot sync) over `item_stack.damage_item(...)` (unbreaking, break effects, stats), and `entity.spawn_at_location(...)` over constructing `ItemEntity::new(...)` manually (`ItemSpawnEvent`).
- **Outgoing packets can re-enter plugins.** `PacketSentEvent` runs synchronously (`fire_blocking`) on outgoing play packets when a plugin listens to it. Even sending a sound, swing or velocity packet can invoke plugin code, so never hold a Brain or entity lock across packet sends.
- **SimulatedPlayer task spawning.** `ClientPlatform::spawn_task` returns `None` for `SimulatedPlayer`, whereas `Player::spawn_task` submits the future to the server runtime when `world.server` is available (returning `None` only if the server is unavailable). Use `Player::spawn_task` instead of `player.client.spawn_task` for async player paths that should run in GameTests.
- **Post-attack and mid-iteration hooks.** Check the return value of `damage_with_context` and invoke `EnchantmentHelper::on_post_attack` where vanilla runs post-attack hooks (Thorns, etc.). When iterating over active effects or entities whose callbacks can kill an entity or trigger a Totem of Undying, handle mid-iteration state clearing safely.

## Shared behaviour belongs in shared code

Before writing behaviour inside one mob, block or item, find where vanilla defines it. If vanilla puts it on a base class, a shared goal, the navigator or the packet handler, put it there in Pumpkin, and check what that changes for everything else that uses it. If that is too big for the PR, leave it out and note the gap. Do not add another copy.

When two or more types from the same vanilla base class repeat the same overrides, move them into a shared base struct, helper, or trait default instead of copying per type.

Never special-case a single type inside shared code. Fix the general rule or read the property from data.

- **No half-generic hooks.** Do not add a trait method with a default and override it for the one type you are porting when vanilla's rule covers every type. When you add a new default cap or guard in shared code (such as `max_passengers`), grep every existing type that implements its own rule and wire all of them to the new hook in the same PR.
- **Gate once where vanilla gates, and preserve `force` bypasses.** Put a check in the single method vanilla overrides, not repeated in both the caller and every override. When vanilla's entry point takes a `force` flag that skips the check for internal callers (jockeys, commands, loading), keep a separate forced path so those callers are not silently blocked.
- **Keep layers clean.** Storage, chunk formats, ray casting and packet code do not know about specific blocks, items or mobs. A load-time repair or a branch for one type in a low-level layer means a generic mechanism is missing. Build that, or leave it out.

## Fit the existing infrastructure

If your change does not fit the infrastructure as it is (a lock, the brain tick, plugin callbacks reentering the code, the island scheduler), do not build a private workaround inside one type: an effect queue, deferred callbacks, a hand-rolled state sync around a shared call. First check how existing code handles the same situation; usually it already works. If it is a real gap, fix it once in shared code, in its own PR. Private mechanisms also pull in extra conditions vanilla does not have to keep themselves consistent, and those are observable.

## Reuse before you write

Search `pumpkin-core` and `pumpkin-data` before writing any enum, helper, math routine, lookup or check. Most of what a port needs already exists somewhere.

- If you find yourself writing manual conversions between two enums with the same variants, delete the duplicate and reuse the existing type.
- If vanilla has one method with a parameter (such as checking submersion by fluid tag), write one helper with that parameter instead of near copies.
- If the same logic appears in several places, it gets one helper on the type vanilla puts it on.

## Data, tags and properties

- Gameplay values come from `pumpkin-data`, generated from the extracted vanilla data in `assets/`. If a value is there but not generated, extend the codegen.
- If it is not in `assets/`, the fix belongs in the [Extractor](https://github.com/Pumpkin-MC/Extractor), not a hardcoded copy or a hand-written mapping table. Values that vanilla keeps in private fields or registries can still be extracted: use an access widener, or reflection when an access widener does not fit. Prepare the Extractor change and hand it over so the human can open the Extractor PR alongside the Pumpkin one.
- The one exception is a value that has not changed across many years of versions, belongs to a small closed set, and that vanilla writes as a literal (not something datapacks can change). That can stay a named constant. Say in the PR why it was not extracted.
- Use the tag or property vanilla checks, never a hand-written list. Hand lists miss members and go stale on the next update.
- A list built from which Java classes override a method (shapes, sounds per block set, which entities ignore an effect) is per-type data too. Extract it, or put the override on the matching Pumpkin type. Never match on ids or name suffixes.
- If you are about to write a comment saying the generated data lacks something, fix the generator or the Extractor instead of hardcoding the missing part.
- Java `static final` behaviour constants (not data-driven properties that belong in `assets/` or the Extractor, or values meeting the exception above) stay as named Rust constants with the Java name. Name every literal that repeats or has a vanilla name.
- No fallbacks that invent data when a lookup fails. Codegen should fail loudly on missing required data.
- Never edit generated files; fix the generator.

## Plugin events

- If an event exists for what you are porting, fire it where existing callers fire it, with the same payload, and honour cancellation.
- Check cancellation before changing state, so a cancelled action leaves everything as it was.
- A cancelled action must not retry every tick. Track the last attempted state or cooldown so plugins are not flooded.
- When you move logic to another place, make sure cancellation still applies.
- Do not fire runtime events while loading data.
- Do not assume a generic spawn, kick, damage or drop helper fires the specific event a plugin expects. Check.

## Input from disk, config and network

- Read saved data as leniently as vanilla's codecs do: accept every numeric type and every form vanilla itself writes.
- Optional fields must reset to their vanilla read default when the key is absent (do not only update inside `if let Some(...)`, which leaves stale state on reload), and one missing field must not discard the whole file.
- Check what the base or blanket `NBTStorage` implementation already reads and writes before calling sub-helpers manually, so keys are not duplicated.
- Treat loaded values as untrusted. Guard arithmetic that a bad value can overflow.
- Validate network values before narrowing or indexing with them. Bound lengths and allocations.
- Do not break existing installs: config paths, world locations and file formats people already use.

## State, paths and callers

- For every new field, list every place it is written or must be reset, including early returns, death, respawn, dimension changes and loading.
- Find every path that changes the same data, not just the one in the bug report: joins and reloads, main hand and offhand, players and non-players, the tick and the event that interrupts it.
- Use the data in the incoming packet, not cached state that may be older.
- An interaction that returns early can skip the item's own handling, stats and events. Route through the existing handler.
- Remove code paths your change makes dead.
- Concurrent interactions on the same object should claim state atomically. Keep snapshot-and-record of tracked network state (`last_sent_*`) atomic with respect to concurrent writers so updates cannot race. When routing an entity into a shared sync or tick phase, check whether an earlier phase in the tick already clears or consumes the same dirty flag (such as `velocity_dirty`). Do not add a lock where ordering already solves the problem, and never hold one across a plugin callback or an `.await`.
- Use the world or entity random source where vanilla calls `level.getRandom()` or `entity.getRandom()`, not `rand::random`.
- Never key a global map, cache or observer registry by raw pointer address (`usize`) without guaranteed `Drop` cleanup or a monotonic ID; freed addresses get reused and cause ABA collisions.
- When overriding default sync or save logic, keep everything the default did.
- Generic entity data belongs to the generic entity code. Do not save keys vanilla does not save.

## Entity islands and mob AI

Read the Mob AI section of `CONTRIBUTING.md` first.

- Reach reports must be as narrow as the behaviour allows. Reporting global reach without need serialises the whole world's tick.
- Anything that can move or affect things beyond the reported reach must be covered by the reach model, including mid-tick attribute or speed changes that can raise speed above the pre-tick `audited_reach` bound.
- Do not link broad groups of entities to each other or to every player.
- Do not base reach on whether plugins are registered. Nearly every server runs plugins, so "global when any handler exists" means global everywhere.
- Use the mob's own random source where vanilla does. If it lacks a distribution vanilla uses, add it to the shared random; do not seed a new generator from it.

## Plugin API

- The v0.1 WIT and host are frozen. New API goes into v0.2 only.
- Do not add API surface or bump the plugin API version until the server actually uses the new thing.
- Plugin crates have a different license. Do not copy server code into them.

## Merges

- Merge upstream `master` into the branch. Do not rebase or force push someone else's branch.
- Compare the result with a clean merge of both sides. Taking one side of a conflict can silently revert a fix that landed on the other.
- If both sides reworked the same feature, keep the branch's design and carry the other side's additions into it.
- Fix conflicts and failing CI before asking for review.

## Code that reads well in review

- No dead code, no trivial wrappers, no unused API.
- No needless machinery: atomics, locks or processes where a plain comparison or a simple function would do.
- Keep hot paths free of global locks.
- Check `Send`/`Sync` bounds and soundness on anything `unsafe`.
- Imports at the top instead of long inline paths.
- Comments only for what the code cannot say: a real quirk, or why an order matters. One short line. No pointer comment naming the vanilla method on every function, no docs on forwarding methods, no narration. Heavy commenting is the clearest sign of an unreviewed AI PR. Comments must also be true; reviewers check them against vanilla.

## Tests

Do not write tests by default, and keep the test count as small as possible. Most changes need zero new tests: the compiler, clippy, the existing suite, a boot test and a play test cover them. Agent-written test suites are what maintainers trim most often, and a pile of weak tests makes a PR harder to review, not safer. Write a test only when you can name the exact, non-obvious regression it would catch that nothing else would.

Never write tests for:

- Getters, setters, constructors, `Default`, derive output, or constants and static tables checked against a copy of themselves.
- Setting a field by hand and calling the method that reads or resets that same field.
- Restating the implementation formula or mirroring the same lookup table in the test.
- Behaviour that only makes sense in a live world (put that in a GameTest or bot test, never a unit test with a heavily mocked world).
- Variations of the same test with slightly different numbers, or test files that dwarf the production diff.

A test earns its place only when it passes every check below:

- **Catches a real regression.** It fails when the behaviour it covers breaks, and you have seen it fail: revert the fix or break the code locally, watch it go red, then restore.
- **Is independent of the implementation.** The expected value comes from somewhere else: vanilla output, extracted data, known bytes, a chunk dump, or a hand-worked boundary case.
- **Covers something easy to break quietly.** Codecs and parsers (round trips, malformed input, known bytes), ordering, caching, scheduling, off-by-one boundaries, or a bug a small test can reproduce.
- **Uses real code paths.** The real tick, real NBT, real data. No mocking until nothing real is left, no real sleeps, no setup that makes the code under test behave differently.
- **Is minimal and focused.** Usually one small test per real regression, next to the module's existing tests and sized like them.

If a test fails any of these, delete it. Scratch checks written while working are for you, not for the PR.

## Review your own diff before handover

One job per pass:

1. **Additions:** for gameplay and protocol changes, check every added line against decompiled vanilla, naming the Java class and method behind each claim (mark changes with no vanilla counterpart, such as docs, tooling or internal refactors, as N/A).
2. **Deletions:** every removed line (`git diff upstream/master -- <paths> | grep -E '^-' | grep -vE '^---'`). Where did that behaviour go: kept elsewhere, dropped on purpose, or lost?
3. **Blast radius:** for every shared function, field or trait method you touched, find the other callers and say what changes for them. Test those too and mention the change in the description.
4. **Maintainer read:** duplicates, hand lists, special cases, dead code, comments, test size.

For the four-pass review, prefer spawning a fresh, independent review subagent if your harness supports it instead of reviewing your own diff; the author context tends to confirm the assumptions it just wrote. If your harness does not support subagents, run the four passes yourself.

Fix every finding or list it as left on purpose. Do not say something matches vanilla until it has been checked against the Java.

## Testing and claims

- `cargo fmt --check`, clippy with no new warnings, the test suite, and `typos` on the touched crates and their dependents. Boot test with a debug build.
- Use the game test and bot harnesses for behaviour that needs a world or players.
- Measure performance on the same machine and scenario for master and branch, more than once. Treat small moves in untouched code as noise.
- Report only checks that actually happened. "Tested in game" means a human did it with a real client.
- Re-verify every claim, condition, sound name and caller in your handover report and PR draft directly against `git diff` and the codebase. Never summarise from memory.

## PR text

- Conventional title and commits with a scope and colon, subject line only, no tool trailers.
- The title and description must match what the final code does. Update them after every revision. Do not claim a fix the diff does not contain, and use `Part of #...` instead of `Closes #...` unless every requirement of the issue is complete.
- Mention behaviour changes outside the main fix and any gaps left for later.
- Keep unrelated changes out. One change per PR; split when it grows. A real vanilla gap you found along the way is still unrelated: list it, do not fix it in the same diff.
- Name every deliberate divergence from vanilla in the description, with the reason.
- Plain, concise prose that stands on its own. No em dashes, no filler, no "like vanilla", no references to other PRs or to the session.
- Follow `AGENTS.md` for the disclosure line, heading markers, play-test checklist and capture.

## Reviewing a PR

When reviewing a PR (never posting directly to GitHub; hand the draft to the human):

- Check every finding against the decompiled vanilla source and the PR head commit, not memory or the base commit. Do not flag vanilla quirks as bugs.
- Anchor inline comments (`file:line`) only on lines actually changed by the PR. If a PR exposes a bug in untouched code, anchor the comment on the PR line that introduces the interaction and explain the untouched code there.
- Check whether a failing CI check or GameTest already fails or flakes on `master` before blaming the PR.
- Verify the PR description matches the final diff (no leftover claims from dropped commits, no `Closes` on partial trackers) and flag out-of-scope shared changes that belong in their own PR.

## When the human answers reviews

Maintainers accept AI-assisted PRs, but they need a person who understands the change and can explain it. Relaying review comments to an AI and pasting the output back gets PRs refused. Tell the person you work for:

- Answer review comments in your own words.
- Check every suggestion against vanilla before applying it. Reviewers and bots are sometimes wrong.
- When a point is wrong, disagree briefly with the vanilla reason. Address bot findings that are right before asking a maintainer to look.

## Handover

In your final message, tell the person:

1. What changed, per commit.
2. What was verified against vanilla and what was taken on trust.
3. Deliberate divergences and known gaps.
4. What ran, and what could not be verified.
5. A play-test checklist ("do X, expect Y") and exactly what to capture.
6. That they play test, attach the capture and open the PR themselves.
