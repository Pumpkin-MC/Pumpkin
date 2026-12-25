//! Observer timing against vanilla 26.4 `ObserverBlock`: 2 tick delay, 2 tick pulse, shape
//! updates from the facing side only, and the scheduled tick order that clocks depend on.

use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{Facing, ObserverLikeProperties, RedstoneWireLikeProperties},
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::world::BlockFlags;

type Trace = Arc<Mutex<Vec<bool>>>;

/// An unpowered observer, rotated with the test placement.
async fn observer(test: &GameTestContext, facing: Facing) -> GameTestResult<BlockStateId> {
    let mut props = ObserverLikeProperties::default(&Block::OBSERVER);
    props.facing = facing;
    props.powered = false;
    test.world()
        .rotate_block_state(
            props.to_state_id(&Block::OBSERVER),
            test.placement().rotation(),
        )
        .await
}

/// Records each tick whether the observer at `pos` is powered.
fn record_powered(test: &GameTestContext, pos: BlockPos) -> Trace {
    let trace = Trace::default();
    let recorded = trace.clone();
    test.on_each_tick(move |test| {
        let recorded = recorded.clone();
        async move {
            let state = test.block_state_id(&pos).await;
            let powered = Block::from_state_id(state) == &Block::OBSERVER
                && ObserverLikeProperties::from_state_id(state).powered;
            recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(powered);
            Ok(())
        }
    });
    trace
}

/// Records each tick whether the wire at `pos` has power.
fn record_wire_powered(test: &GameTestContext, pos: BlockPos) -> Trace {
    let trace = Trace::default();
    let recorded = trace.clone();
    test.on_each_tick(move |test| {
        let recorded = recorded.clone();
        async move {
            let power =
                RedstoneWireLikeProperties::from_state_id(test.block_state_id(&pos).await).power;
            recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(power != 0);
            Ok(())
        }
    });
    trace
}

/// The tick a trace has reached, to line a change up with the pulses it causes.
fn now(trace: &Trace) -> usize {
    trace.lock().unwrap_or_else(PoisonError::into_inner).len()
}

fn snapshot(trace: &Trace) -> Vec<bool> {
    trace.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// `(rising tick, ticks powered)` for every pulse. A pulse still on at the end has length 0,
/// so it fails every length check instead of hiding.
fn pulses(trace: &[bool]) -> Vec<(usize, usize)> {
    let mut pulses = Vec::new();
    let mut start = None;
    for (tick, &powered) in trace.iter().enumerate() {
        match (powered, start) {
            (true, None) if tick > 0 => start = Some(tick),
            (false, Some(rise)) => {
                pulses.push((rise, tick - rise));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(rise) = start {
        pulses.push((rise, 0));
    }
    pulses
}

/// The pulses that ended before the trace did.
fn finished_pulses(trace: &[bool]) -> Vec<(usize, usize)> {
    pulses(trace).into_iter().filter(|p| p.1 != 0).collect()
}

fn expect(
    test: &GameTestContext,
    condition: bool,
    message: impl FnOnce() -> String,
) -> GameTestResult<()> {
    if condition {
        Ok(())
    } else {
        test.assert_true(false, message())
    }
}

pub(super) async fn test_redstone_observer_pulse_length(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 3, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let target = BlockPos::new(2, 1, 1);
    let observer_pos = BlockPos::new(2, 1, 2);
    test.set_block_default(&target, &Block::STONE).await?;
    test.set_block(&observer_pos, observer(&test, Facing::North).await?)
        .await?;
    let trace = record_powered(&test, observer_pos);

    test.start_sequence()
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(10)
        .then_execute(move |test| {
            let trace = snapshot(&trace);
            async move {
                let pulses = pulses(&trace);
                expect(&test, pulses.len() == 1 && pulses[0].1 == 2, || {
                    format!("expected one 2 tick pulse, got {pulses:?}")
                })
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_redstone_observer_chain(test: GameTestContext) -> GameTestResult<()> {
    const LINKS: i32 = 4;
    test.set_dimensions(LINKS + 3, 3, 3).await?;
    test.build_floor(LINKS + 3, 3, &Block::STONE).await?;
    let target = BlockPos::new(1, 1, 1);
    test.set_block_default(&target, &Block::STONE).await?;
    // Each link watches the one west of it and pulses 2 ticks after it.
    let traces: Vec<Trace> = {
        let mut traces = Vec::new();
        for link in 0..LINKS {
            let pos = BlockPos::new(2 + link, 1, 1);
            test.set_block(&pos, observer(&test, Facing::West).await?)
                .await?;
            traces.push(record_powered(&test, pos));
        }
        traces
    };

    test.start_sequence()
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(2 * LINKS as u32 + 6)
        .then_execute(move |test| {
            let traces: Vec<_> = traces.iter().map(snapshot).collect();
            async move {
                let pulses: Vec<_> = traces.iter().map(|trace| pulses(trace)).collect();
                for (link, pair) in pulses.windows(2).enumerate() {
                    let ok = matches!((pair[0].as_slice(), pair[1].as_slice()), ([(a, 2)], [(b, 2)]) if b - a == 2);
                    expect(&test, ok, || {
                        format!("link {link} -> {} not 2 ticks apart: {pair:?}", link + 1)
                    })?;
                }
                Ok(())
            }
        })
        .then_succeed();
    Ok(())
}

/// Two observers facing each other. Vanilla: A pulses, B sees it 2 ticks later. B's tick was
/// scheduled before A's off tick, so B turns on first and A's off goes unseen; B's off starts A
/// again. A pulse every 6 ticks, B 2 ticks behind A.
pub(super) async fn test_redstone_observer_clock(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(4, 3, 5).await?;
    test.build_floor(4, 5, &Block::STONE).await?;
    let mut traces = Vec::new();
    for z in [1, 3] {
        let a = BlockPos::new(1, 1, z);
        let b = BlockPos::new(2, 1, z);
        traces.push((record_powered(&test, a), record_powered(&test, b)));
    }

    test.start_sequence()
        .then_idle(2)
        .then_execute(|test| async move {
            for z in [1, 3] {
                test.set_block(
                    &BlockPos::new(1, 1, z),
                    observer(&test, Facing::East).await?,
                )
                .await?;
            }
            // Placing B starts A.
            for z in [1, 3] {
                test.set_block(
                    &BlockPos::new(2, 1, z),
                    observer(&test, Facing::West).await?,
                )
                .await?;
            }
            Ok(())
        })
        .then_idle(40)
        .then_execute(move |test| {
            let traces: Vec<_> = traces
                .iter()
                .map(|(a, b)| (snapshot(a), snapshot(b)))
                .collect();
            async move {
                for (a_trace, b_trace) in &traces {
                    let (a, b) = (finished_pulses(a_trace), finished_pulses(b_trace));
                    expect(&test, a.len() >= 5 && a.iter().all(|p| p.1 == 2), || {
                        format!("A pulses {a:?}")
                    })?;
                    expect(&test, a.windows(2).all(|w| w[1].0 - w[0].0 == 6), || {
                        format!("A period is not 6: {a:?}")
                    })?;
                    // Every A pulse gives a 2 tick B pulse 2 ticks later; only the last one
                    // may still be running when recording stops.
                    let expected: Vec<_> = a
                        .iter()
                        .map(|a| (a.0 + 2, 2))
                        .filter(|b| b.0 + b.1 < b_trace.len())
                        .collect();
                    expect(&test, b == expected, || {
                        format!("B is not a 2 tick pulse 2 ticks behind A: {a:?} {b:?}")
                    })?;
                }
                // Same build, same tick: identical traces.
                expect(&test, traces[0] == traces[1], || {
                    "the two clocks differ".into()
                })
            }
        })
        .then_succeed();
    Ok(())
}

/// Changes the observed block gets from its own neighbors: a wall's sides and centre post, a
/// note block's note, a wire's power.
pub(super) async fn test_redstone_observer_indirect_changes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(10, 3, 4).await?;
    test.build_floor(10, 4, &Block::STONE).await?;
    let wall = BlockPos::new(1, 1, 1);
    let note = BlockPos::new(4, 1, 1);
    let wire = BlockPos::new(7, 1, 1);
    test.set_block_default(&wall, &Block::COBBLESTONE_WALL)
        .await?;
    test.set_block_default(&note, &Block::NOTE_BLOCK).await?;
    test.set_block_default(&wire, &Block::REDSTONE_WIRE).await?;
    let mut traces = Vec::new();
    for target in [wall, note, wire] {
        let pos = BlockPos::new(target.0.x, 1, 2);
        test.set_block(&pos, observer(&test, Facing::North).await?)
            .await?;
        traces.push(record_powered(&test, pos));
    }

    let player = test
        .spawn_simulated_player("NoteTuner", Vector3::new(4.5, 1.0, 3.5), GameMode::Survival)
        .await?;

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| {
            let player = player.clone();
            async move {
                // East side only: the wall gets a low east side.
                test.set_block_default(&BlockPos::new(2, 1, 1), &Block::COBBLESTONE_WALL)
                    .await?;
                player.use_block(&test.absolute_pos(&note), Hand::Right)?;
                test.set_block_default(&BlockPos::new(8, 1, 1), &Block::REDSTONE_BLOCK)
                    .await
            }
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            // Both sides: a straight wall loses its centre post.
            test.set_block_default(&BlockPos::new(0, 1, 1), &Block::COBBLESTONE_WALL)
                .await
        })
        .then_idle(8)
        .then_execute(move |test| {
            let traces: Vec<_> = traces.iter().map(snapshot).collect();
            async move {
                let names = ["wall", "note block", "wire"];
                for ((trace, name), expected) in traces.iter().zip(names).zip([2, 1, 1]) {
                    // Setup pulses don't count: the wall also connects to its observer.
                    let pulses: Vec<_> = pulses(trace).into_iter().filter(|p| p.0 > 4).collect();
                    expect(
                        &test,
                        pulses.len() == expected && pulses.iter().all(|p| p.1 == 2),
                        || format!("{name}: expected {expected} pulses, got {pulses:?}"),
                    )?;
                }
                let wall_state = test.block_state_id(&wall).await;
                expect(
                    &test,
                    wall_state != Block::COBBLESTONE_WALL.default_state.id,
                    || "the observed wall never changed".into(),
                )
            }
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `updateShape` starts a signal only for `FACING`; changes on the other five sides
/// stay unseen.
pub(super) async fn test_redstone_observer_ignores_other_sides(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let observer_pos = BlockPos::new(2, 1, 2);
    test.set_block(&observer_pos, observer(&test, Facing::North).await?)
        .await?;
    let trace = record_powered(&test, observer_pos);
    let others = [
        BlockPos::new(1, 1, 2),
        BlockPos::new(3, 1, 2),
        BlockPos::new(2, 1, 3),
        BlockPos::new(2, 2, 2),
        BlockPos::new(2, 0, 2),
    ];

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            for pos in others {
                test.set_block_default(&pos, &Block::DIRT).await?;
            }
            Ok(())
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            test.set_block_default(&BlockPos::new(2, 1, 1), &Block::DIRT)
                .await
        })
        .then_idle(8)
        .then_execute(move |test| {
            let trace = snapshot(&trace);
            async move {
                let pulses = pulses(&trace);
                expect(
                    &test,
                    pulses.len() == 1 && pulses[0].0 > 10 && pulses[0].1 == 2,
                    || format!("expected one pulse, from the front only, got {pulses:?}"),
                )
            }
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `startSignal` skips a change while a tick is pending, which covers the whole pulse
/// (the off tick is pending while powered): three changes within it give one pulse. The
/// sequence changes blocks before the level tick, like a player action, so the pulse is
/// recorded one tick after the change.
pub(super) async fn test_redstone_observer_rapid_changes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 3, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let target = BlockPos::new(2, 1, 1);
    let observer_pos = BlockPos::new(2, 1, 2);
    test.set_block_default(&target, &Block::STONE).await?;
    test.set_block(&observer_pos, observer(&test, Facing::North).await?)
        .await?;
    let trace = record_powered(&test, observer_pos);
    let changed_at = Arc::new(Mutex::new(0));
    let (mark, marked) = (trace.clone(), changed_at.clone());

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            *marked.lock().unwrap_or_else(PoisonError::into_inner) = now(&mark);
            async move { test.set_block_default(&target, &Block::DIRT).await }
        })
        // Tick pending.
        .then_idle(1)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::STONE).await },
        )
        // Powered.
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(10)
        .then_execute(move |test| {
            let trace = snapshot(&trace);
            let changed_at = *changed_at.lock().unwrap_or_else(PoisonError::into_inner);
            async move {
                let pulses = pulses(&trace);
                expect(
                    &test,
                    pulses.len() == 1 && pulses[0].1 == 2 && pulses[0].0 == changed_at + 1,
                    || {
                        format!(
                            "expected one 2 tick pulse rising at tick {}, got {pulses:?}",
                            changed_at + 1
                        )
                    },
                )
            }
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `updateNeighborsInFront` and `affectNeighborsAfterRemoval`: the observer strongly
/// powers the block behind it, and removing it mid-pulse updates that block's neighbors.
pub(super) async fn test_redstone_observer_output_through_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 3, 6).await?;
    test.build_floor(5, 6, &Block::STONE).await?;
    let target = BlockPos::new(2, 1, 1);
    let observer_pos = BlockPos::new(2, 1, 2);
    let wire = BlockPos::new(2, 1, 4);
    test.set_block_default(&target, &Block::STONE).await?;
    test.set_block(&observer_pos, observer(&test, Facing::North).await?)
        .await?;
    test.set_block_default(&BlockPos::new(2, 1, 3), &Block::STONE)
        .await?;
    test.set_block_default(&wire, &Block::REDSTONE_WIRE).await?;
    let observer_trace = record_powered(&test, observer_pos);
    let wire_trace = record_wire_powered(&test, wire);

    test.start_sequence()
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(8)
        .then_execute(move |test| {
            let (observer, wire) = (snapshot(&observer_trace), snapshot(&wire_trace));
            async move {
                expect(
                    &test,
                    matches!(pulses(&observer).as_slice(), [(_, 2)]) && observer == wire,
                    || format!("the wire doesn't follow the observer: {observer:?} {wire:?}"),
                )
            }
        })
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::STONE).await },
        )
        .then_wait_until(move |test| async move {
            let state = test.block_state_id(&observer_pos).await;
            test.assert_true(
                ObserverLikeProperties::from_state_id(state).powered,
                "observer not powered yet",
            )
        })
        .then_execute(move |test| async move {
            test.set_block_default(&observer_pos, &Block::AIR).await
        })
        .then_idle(1)
        .then_execute(move |test| async move {
            let power =
                RedstoneWireLikeProperties::from_state_id(test.block_state_id(&wire).await).power;
            test.assert_true(power == 0, format!("wire kept power {power} after removal"))
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `updateNeighborsInFront` names the observer as the source of every output update.
/// Frosted ice melts on an update from frosted ice, so a lone block two behind the observer
/// must survive the pulse.
pub(super) async fn test_redstone_observer_output_source(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 3, 6).await?;
    test.build_floor(5, 6, &Block::STONE).await?;
    let target = BlockPos::new(2, 1, 1);
    let observer_pos = BlockPos::new(2, 1, 2);
    let lone_ice = BlockPos::new(2, 1, 4);
    test.set_block_default(&target, &Block::STONE).await?;
    test.set_block(&observer_pos, observer(&test, Facing::North).await?)
        .await?;
    // Without updates, so the ice doesn't melt while it is built.
    for pos in [BlockPos::new(2, 1, 3), lone_ice] {
        test.world()
            .set_block_state(
                &test.absolute_pos(&pos),
                Block::FROSTED_ICE.default_state.id,
                BlockFlags::empty(),
            )
            .await?;
    }
    let trace = record_powered(&test, observer_pos);

    test.start_sequence()
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(8)
        .then_execute(move |test| {
            let trace = snapshot(&trace);
            async move {
                let block = Block::from_state_id(test.block_state_id(&lone_ice).await);
                expect(
                    &test,
                    matches!(pulses(&trace).as_slice(), [(_, 2)]) && block == &Block::FROSTED_ICE,
                    || {
                        format!(
                            "pulses {:?}, the lone ice became {}",
                            pulses(&trace),
                            block.name
                        )
                    },
                )
            }
        })
        .then_succeed();
    Ok(())
}

/// An observer whose watched block is in the next chunk.
pub(super) async fn test_redstone_observer_chunk_border(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(18, 3, 3).await?;
    test.build_floor(18, 3, &Block::STONE).await?;
    let border = (0..17)
        .find(|&x| {
            test.absolute_pos(&BlockPos::new(x, 1, 1)).chunk_position()
                != test
                    .absolute_pos(&BlockPos::new(x + 1, 1, 1))
                    .chunk_position()
        })
        .ok_or_else(|| GameTestError::World("no chunk border in the test area".into()))?;
    let observer_pos = BlockPos::new(border, 1, 1);
    let target = BlockPos::new(border + 1, 1, 1);
    test.set_block_default(&target, &Block::STONE).await?;
    test.set_block(&observer_pos, observer(&test, Facing::East).await?)
        .await?;
    let trace = record_powered(&test, observer_pos);

    test.start_sequence()
        .then_idle(2)
        .then_execute(
            move |test| async move { test.set_block_default(&target, &Block::DIRT).await },
        )
        .then_idle(8)
        .then_execute(move |test| {
            let trace = snapshot(&trace);
            async move {
                let pulses = pulses(&trace);
                expect(&test, pulses.len() == 1 && pulses[0].1 == 2, || {
                    format!("expected one 2 tick pulse across the border, got {pulses:?}")
                })
            }
        })
        .then_succeed();
    Ok(())
}

/// Manual benchmark: 256 observer clocks, logs the mean wall time per game tick. The test
/// server ticks as fast as it can, so this is the tick cost.
pub(super) async fn test_redstone_observer_clock_bench(
    test: GameTestContext,
) -> GameTestResult<()> {
    const SIDE: i32 = 16;
    const TICKS: u32 = 200;
    test.set_dimensions(SIDE * 3, 3, SIDE * 2).await?;
    test.build_floor(SIDE * 3, SIDE * 2, &Block::STONE).await?;
    let started = Arc::new(Mutex::new(None));
    let start = started.clone();

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            let start = start.clone();
            async move {
                for x in 0..SIDE {
                    for z in 0..SIDE {
                        test.set_block(
                            &BlockPos::new(x * 3, 1, z * 2),
                            observer(&test, Facing::East).await?,
                        )
                        .await?;
                        test.set_block(
                            &BlockPos::new(x * 3 + 1, 1, z * 2),
                            observer(&test, Facing::West).await?,
                        )
                        .await?;
                    }
                }
                *start.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(std::time::Instant::now());
                Ok(())
            }
        })
        .then_idle(TICKS)
        .then_execute(move |_| {
            let started = *started.lock().unwrap_or_else(PoisonError::into_inner);
            async move {
                if let Some(started) = started {
                    tracing::info!(
                        "observer clock bench: {} clocks, {:.3} ms per tick",
                        SIDE * SIDE,
                        started.elapsed().as_secs_f64() * 1000.0 / f64::from(TICKS)
                    );
                }
                Ok(())
            }
        })
        .then_succeed();
    Ok(())
}
