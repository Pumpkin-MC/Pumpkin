use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{
        ComparatorLikeProperties, CopperBulbLikeProperties, Facing, HorizontalFacing,
        ModeComparator, ObserverLikeProperties, RedstoneOreLikeProperties,
        RedstoneWallTorchProperties, RedstoneWireLikeProperties, RepeaterLikeProperties,
        StickyPistonLikeProperties,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::math::position::BlockPos;

async fn rotated(test: &GameTestContext, state_id: BlockStateId) -> GameTestResult<BlockStateId> {
    test.world()
        .rotate_block_state(state_id, test.placement().rotation())
        .await
}

fn assertion_err(
    test: &GameTestContext,
    pos: BlockPos,
    message: impl Into<String>,
) -> GameTestError {
    GameTestError::Assertion {
        tick: test.tick(),
        position: Some(pos),
        message: message.into(),
    }
}

fn wire_power(state_id: BlockStateId) -> u8 {
    RedstoneWireLikeProperties::from_state_id(state_id).power
}

async fn assert_wire_power(
    test: &GameTestContext,
    pos: &BlockPos,
    expected: u8,
    context: &str,
) -> GameTestResult<()> {
    let actual = wire_power(test.block_state_id(pos).await);
    if actual != expected {
        return Err(assertion_err(
            test,
            *pos,
            format!("{context}: expected power {expected}, got {actual}"),
        ));
    }
    Ok(())
}

fn lamp_state(lit: bool) -> BlockStateId {
    let mut props = RedstoneOreLikeProperties::default(&Block::REDSTONE_LAMP);
    props.lit = lit;
    props.to_state_id(&Block::REDSTONE_LAMP)
}

fn bulb_state(lit: bool, powered: bool) -> BlockStateId {
    let mut props = CopperBulbLikeProperties::default(&Block::COPPER_BULB);
    props.lit = lit;
    props.powered = powered;
    props.to_state_id(&Block::COPPER_BULB)
}

fn piston_state(block: &Block, facing: Facing, extended: bool) -> BlockStateId {
    let mut props = StickyPistonLikeProperties::default(block);
    props.facing = facing;
    props.extended = extended;
    props.to_state_id(block)
}

fn repeater_state(facing: HorizontalFacing, delay: u8, powered: bool) -> BlockStateId {
    let mut props = RepeaterLikeProperties::default(&Block::REPEATER);
    props.facing = facing;
    props.delay = delay;
    props.powered = powered;
    props.to_state_id(&Block::REPEATER)
}

fn comparator_state(facing: HorizontalFacing, mode: ModeComparator, powered: bool) -> BlockStateId {
    let mut props = ComparatorLikeProperties::default(&Block::COMPARATOR);
    props.facing = facing;
    props.mode = mode;
    props.powered = powered;
    props.to_state_id(&Block::COMPARATOR)
}

fn observer_state(facing: Facing, powered: bool) -> BlockStateId {
    let mut props = ObserverLikeProperties::default(&Block::OBSERVER);
    props.facing = facing;
    props.powered = powered;
    props.to_state_id(&Block::OBSERVER)
}

/// Vanilla comparator 2-gt observer pulse rejection:
/// an observer's 2-gt pulse into a comparator turns off before the comparator's scheduled tick
/// evaluates the input, so the comparator never turns on (copper bulb stays unlit), whereas
/// a 2-tick repeater (4-gt pulse) DOES activate the comparator and toggles the bulb.
pub(super) async fn test_redstone_comparator_rejects_observer_pulse(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 6).await?;
    test.build_floor(7, 6, &Block::STONE).await?;

    // Lane z=1: observer -> comparator -> copper bulb (must stay unlit).
    let obs_trigger = BlockPos::new(0, 1, 1);
    let obs_pos = BlockPos::new(1, 1, 1);
    let comp_reject = BlockPos::new(2, 1, 1);
    let bulb_reject = BlockPos::new(3, 1, 1);

    test.set_block(
        &obs_pos,
        rotated(&test, observer_state(Facing::West, false)).await?,
    )
    .await?;
    test.set_block(
        &comp_reject,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block(&bulb_reject, bulb_state(false, false))
        .await?;

    // Lane z=4: observer -> 2-tick repeater (extends to 4 gt) -> comparator -> copper bulb (must toggle lit).
    let ext_trigger = BlockPos::new(0, 1, 4);
    let ext_obs = BlockPos::new(1, 1, 4);
    let ext_rep = BlockPos::new(2, 1, 4);
    let comp_accept = BlockPos::new(3, 1, 4);
    let bulb_accept = BlockPos::new(4, 1, 4);

    test.set_block(
        &ext_obs,
        rotated(&test, observer_state(Facing::West, false)).await?,
    )
    .await?;
    test.set_block(
        &ext_rep,
        rotated(&test, repeater_state(HorizontalFacing::West, 2, false)).await?,
    )
    .await?;
    test.set_block(
        &comp_accept,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block(&bulb_accept, bulb_state(false, false))
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            test.set_block_default(&obs_trigger, &Block::STONE).await?;
            test.set_block_default(&ext_trigger, &Block::STONE).await
        })
        .then_idle(14)
        .then_execute(move |test| async move {
            test.assert_block_state(&bulb_reject, bulb_state(false, false))
                .await?;
            test.assert_block_state(&bulb_accept, bulb_state(true, false))
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `DiodeBlock` `TickPriority::ExtremelyHigh` vs `TickPriority::High`:
/// when a single pulse drives both a perpendicular lock repeater (`ExtremelyHigh` because
/// `is_target_not_aligned` is true) and an aligned data repeater (`High`) into the same target
/// repeater on the exact same tick, the lock repeater fires first and locks the target OFF.
pub(super) async fn test_redstone_diode_priority_lock_beats_data(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 6).await?;
    test.build_floor(7, 6, &Block::STONE).await?;

    // Common dust bus powered simultaneously at (1,1,2):
    //   data path: (1,1,2) -> (2,1,2) -> rep_data(3,1,2, West, delay 1) -> rep_target(4,1,2, West, delay 1) -> lamp(5,1,2)
    //   lock path: (1,1,2) -> (1,1,3) -> (2,1,3) -> (3,1,3) -> (4,1,4) -> rep_lock(4,1,3, South, delay 1) -> locks rep_target(4,1,2)
    // Wait: both rep_data and rep_lock must be powered on the EXACT same tick (same dust network!).
    //   dust: (2,1,2), (2,1,3), (2,1,4), (3,1,4), (4,1,4)
    //   rep_data at (3,1,2, West, delay 1) reads dust (2,1,2), outputs East into rep_target (4,1,2) [aligned -> High].
    //   rep_lock at (4,1,3, South, delay 1) reads dust (4,1,4), outputs North into rep_target (4,1,2) [perpendicular -> ExtremelyHigh].
    let src_pos = BlockPos::new(1, 1, 2);
    let rep_data = BlockPos::new(3, 1, 2);
    let rep_lock = BlockPos::new(4, 1, 3);
    let rep_target = BlockPos::new(4, 1, 2);
    let lamp_pos = BlockPos::new(5, 1, 2);

    for pos in [
        BlockPos::new(2, 1, 2),
        BlockPos::new(2, 1, 3),
        BlockPos::new(2, 1, 4),
        BlockPos::new(3, 1, 4),
        BlockPos::new(4, 1, 4),
    ] {
        test.set_block_default(&pos, &Block::REDSTONE_WIRE).await?;
    }
    test.set_block(
        &rep_data,
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(
        &rep_lock,
        rotated(&test, repeater_state(HorizontalFacing::South, 1, false)).await?,
    )
    .await?;
    test.set_block(
        &rep_target,
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(&lamp_pos, lamp_state(false)).await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            test.set_block_default(&src_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            let target =
                RepeaterLikeProperties::from_state_id(test.block_state_id(&rep_target).await);
            if !target.locked || target.powered {
                return Err(assertion_err(
                    &test,
                    rep_target,
                    format!(
                        "expected rep_lock (ExtremelyHigh) to lock rep_target OFF before rep_data (High); locked={}, powered={}",
                        target.locked, target.powered
                    ),
                ));
            }
            test.assert_block_state(&lamp_pos, lamp_state(false)).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla D-flip-flop / CPU register cell using a locked repeater:
/// while locked, input changes are ignored; pulsing unlock latches D=1 (and holds after D=0),
/// then a second unlock pulse with D=0 latches Q=0.
pub(super) async fn test_redstone_d_flip_flop_repeater_lock(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 6).await?;
    test.build_floor(6, 6, &Block::STONE).await?;

    let d_in = BlockPos::new(1, 1, 2);
    let data_rep = BlockPos::new(2, 1, 2);
    let q_lamp = BlockPos::new(3, 1, 2);
    let lock_rep = BlockPos::new(2, 1, 3);
    let lock_src = BlockPos::new(2, 1, 4);

    // Start locked with D=0, Q=0.
    test.set_block_default(&lock_src, &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block(
        &lock_rep,
        rotated(&test, repeater_state(HorizontalFacing::South, 1, true)).await?,
    )
    .await?;
    test.set_block(
        &data_rep,
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(&q_lamp, lamp_state(false)).await?;

    test.start_sequence()
        .then_idle(4)
        // While locked, set D=1 -> Q must stay 0.
        .then_execute(move |test| async move {
            test.set_block_default(&d_in, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_state(&q_lamp, lamp_state(false)).await?;
            // Unlock briefly while D=1 -> latches Q=1.
            test.set_air(&lock_src).await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_block_default(&lock_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.assert_block_state(&q_lamp, lamp_state(true)).await?;
            // Remove D=1 while locked -> Q must HOLD 1.
            test.set_air(&d_in).await
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            test.assert_block_state(&q_lamp, lamp_state(true)).await?;
            // Unlock briefly while D=0 -> latches Q=0.
            test.set_air(&lock_src).await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_block_default(&lock_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            test.assert_block_state(&q_lamp, lamp_state(false)).await
        })
        .then_succeed();
    Ok(())
}

async fn assert_shift_stages(
    test: &GameTestContext,
    stage_xs: [i32; 4],
    expected: [bool; 4],
    label: &str,
) -> GameTestResult<()> {
    let mut actual = [false; 4];
    for (slot, x) in actual.iter_mut().zip(stage_xs) {
        let id = test.block_state_id(&BlockPos::new(x, 1, 2)).await;
        *slot = RepeaterLikeProperties::from_state_id(id).powered;
    }
    if actual != expected {
        return Err(assertion_err(
            test,
            BlockPos::new(stage_xs[0], 1, 2),
            format!("{label}: expected {expected:?}, got {actual:?}"),
        ));
    }
    Ok(())
}

/// Vanilla 4-bit serial-in parallel-out shift register using locked repeaters:
/// shifts serial bits `1, 0, 1, 1` across 4 stages on 4 clock pulses and reads `[1, 1, 0, 1]`.
pub(super) async fn test_redstone_4bit_shift_register(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(10, 4, 7).await?;
    test.build_floor(10, 7, &Block::STONE).await?;

    // 4 locked data repeaters at x=2,4,6,8, z=2 (delay 1, facing West -> outputs East),
    // separated by 3 unlocked 1-tick buffer repeaters at x=3,5,7, z=2 so all 4 stages sample
    // the previous stage simultaneously without depending on tick-order between adjacent stages.
    // 4 lock repeaters at x=2,4,6,8, z=3 (facing South -> outputs North into data repeaters).
    // Clock bus at x=2..=8, z=4, driven by clk_src at (1,1,4) (normally ON = locked; pulse OFF for 3 gt).
    let data_in = BlockPos::new(1, 1, 2);
    let clk_src = BlockPos::new(1, 1, 4);
    let stage_xs = [2, 4, 6, 8];

    test.set_block_default(&clk_src, &Block::REDSTONE_BLOCK)
        .await?;
    for x in 2..=8 {
        test.set_block_default(&BlockPos::new(x, 1, 4), &Block::REDSTONE_WIRE)
            .await?;
        test.set_block(
            &BlockPos::new(x, 1, 2),
            rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
        )
        .await?;
    }
    for x in stage_xs {
        test.set_block(
            &BlockPos::new(x, 1, 3),
            rotated(&test, repeater_state(HorizontalFacing::South, 1, true)).await?,
        )
        .await?;
    }

    test.start_sequence()
        .then_idle(4)
        // Shift bit 1: D=1 (3-gt unlock lets locked stages latch their buffer before re-locking).
        .then_execute(move |test| async move {
            test.set_block_default(&data_in, &Block::REDSTONE_BLOCK)
                .await?;
            test.set_air(&clk_src).await
        })
        .then_idle(3)
        .then_execute(move |test| async move {
            test.set_block_default(&clk_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(5)
        // Shift bit 2: D=0
        .then_execute(move |test| async move {
            test.set_air(&data_in).await?;
            test.set_air(&clk_src).await
        })
        .then_idle(3)
        .then_execute(move |test| async move {
            test.set_block_default(&clk_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(5)
        // Shift bit 3: D=1
        .then_execute(move |test| async move {
            assert_shift_stages(
                &test,
                stage_xs,
                [false, true, false, false],
                "after pulse 2",
            )
            .await?;
            test.set_block_default(&data_in, &Block::REDSTONE_BLOCK)
                .await?;
            test.set_air(&clk_src).await
        })
        .then_idle(3)
        .then_execute(move |test| async move {
            test.set_block_default(&clk_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(5)
        // Shift bit 4: D=1
        .then_execute(move |test| async move {
            assert_shift_stages(&test, stage_xs, [true, false, true, false], "after pulse 3")
                .await?;
            test.set_air(&clk_src).await
        })
        .then_idle(3)
        .then_execute(move |test| async move {
            test.set_block_default(&clk_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            // Expected parallel outputs from newest (x=2) to oldest (x=8): [1, 1, 0, 1].
            assert_shift_stages(&test, stage_xs, [true, true, false, true], "shift register").await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla hex (base-16) comparator ALU:
/// computes `min(15, A + B)` via `15 - max(0, (15 - A) - B)` across three subtract comparators
/// and verifies `4 + 5 = 9`, `7 + 6 = 13`, and `10 + 8 = 15` (clamped).
pub(super) async fn test_redstone_hex_analog_adder(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(18, 4, 16).await?;
    test.build_floor(18, 16, &Block::STONE).await?;

    // Helper: feed exact signal strength `s` into `target` by placing a redstone block `(16 - s)`
    // blocks away along a dust line.
    // Layout along x=1..=10, z=2:
    //   C1 at (4,1,2, West, Sub): back = redstone_block(3,1,2) [15], side = A at (4,1,3) -> outputs (15 - A) to (5,1,2)
    //   C2 at (6,1,2, West, Sub): back = dust(5,1,2) [15 - A], side = B at (6,1,3) -> outputs max(0, 15 - A - B) to (7,1,2)
    //   C3 at (8,1,2, North, Sub)? No: put C3 at (8,1,3, North, Sub) with back = redstone_block(8,1,2) [15]?
    //     Wait: (7,1,2) is dust outputting from C2! So put C3 at (8,1,2, South, Sub):
    //     back = redstone_block(8,1,3) [15], West side = dust(7,1,2) [15 - A - B], outputs North to out_dust(8,1,1)!
    let c1 = BlockPos::new(4, 1, 2);
    let c2 = BlockPos::new(6, 1, 2);
    let c3 = BlockPos::new(8, 1, 2);
    let out_dust = BlockPos::new(8, 1, 1);

    test.set_block_default(&BlockPos::new(3, 1, 2), &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block(
        &c1,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Subtract, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &c2,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Subtract, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(7, 1, 2), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(8, 1, 3), &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block(
        &c3,
        rotated(
            &test,
            comparator_state(HorizontalFacing::South, ModeComparator::Subtract, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&out_dust, &Block::REDSTONE_WIRE)
        .await?;

    // Input A dust line: (4,1,3..=14) — placing a redstone block at z = 3 + (16 - A) gives strength A at (4,1,3).
    // Input B dust line: (6,1,3..=14) — placing a redstone block at z = 3 + (16 - B) gives strength B at (6,1,3).
    for z in 3..=14 {
        test.set_block_default(&BlockPos::new(4, 1, z), &Block::REDSTONE_WIRE)
            .await?;
        test.set_block_default(&BlockPos::new(6, 1, z), &Block::REDSTONE_WIRE)
            .await?;
    }

    // Test 1: A = 4 (block at z = 15 -> dust at z=14 is 15, ..., z=3 is 4), B = 5 (block at z = 14 -> z=3 is 5).
    // Formula: block at z = 3 + (16 - val): val=4 -> z=15, val=5 -> z=14.
    test.set_block_default(&BlockPos::new(4, 1, 15), &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block_default(&BlockPos::new(6, 1, 14), &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(10)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &out_dust, 9, "hex adder 4 + 5 = 9").await?;
            // Test 2: A = 7 (z=12), B = 6 (z=13) -> 13.
            test.set_air(&BlockPos::new(4, 1, 15)).await?;
            test.set_air(&BlockPos::new(6, 1, 14)).await?;
            test.set_block_default(&BlockPos::new(4, 1, 12), &Block::REDSTONE_BLOCK)
                .await?;
            test.set_block_default(&BlockPos::new(6, 1, 13), &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &out_dust, 13, "hex adder 7 + 6 = 13").await?;
            // Test 3: A = 10 (z=9), B = 8 (z=11) -> 15 (clamped).
            test.set_block_default(&BlockPos::new(4, 1, 9), &Block::REDSTONE_BLOCK)
                .await?;
            test.set_block_default(&BlockPos::new(6, 1, 11), &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &out_dust, 15, "hex adder 10 + 8 = 15 (clamped)").await
        })
        .then_succeed();
    Ok(())
}

async fn assert_one_hot(
    test: &GameTestContext,
    lamps: &[BlockPos; 4],
    active_idx: usize,
) -> GameTestResult<()> {
    for (i, pos) in lamps.iter().enumerate() {
        test.assert_block_state(pos, lamp_state(i == active_idx))
            .await?;
    }
    Ok(())
}

/// Vanilla 2-to-4 binary address decoder:
/// decodes 2-bit address `(A0, A1)` into 4 mutually-exclusive active-high output lamps
/// (`00 -> Y0`, `01 -> Y1`, `10 -> Y2`, `11 -> Y3`).
#[expect(
    clippy::too_many_lines,
    reason = "sets up 4-output address decoder and tests all 4 binary addresses"
)]
pub(super) async fn test_redstone_2to4_binary_decoder(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(12, 6, 20).await?;
    test.build_floor(12, 20, &Block::STONE).await?;

    let a0_pos = BlockPos::new(0, 1, 1);
    let a1_pos = BlockPos::new(0, 1, 9);

    let mut inv_torch = RedstoneWallTorchProperties::default(&Block::REDSTONE_WALL_TORCH);
    inv_torch.facing = HorizontalFacing::South;
    inv_torch.lit = true;
    let inv_torch_id = rotated(&test, inv_torch.to_state_id(&Block::REDSTONE_WALL_TORCH)).await?;

    // Spacing 4 leaves a 1-block air gap between tap stone (t+2) and the next rail (t+4).
    // Repeater at x=1 strongly powers stone at x=2 so both the direct rail (x=3..=9) and the
    // inverting torch at (2,1,z+1) respond to the input block at x=0.
    // Rail A0 (z=1) and !A0 (z=5):
    test.set_block(
        &BlockPos::new(1, 1, 1),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::STONE)
        .await?;
    test.set_block(&BlockPos::new(2, 1, 2), inv_torch_id)
        .await?;
    for z in 3..=5 {
        test.set_block_default(&BlockPos::new(2, 1, z), &Block::REDSTONE_WIRE)
            .await?;
    }

    // Rail A1 (z=9) and !A1 (z=13):
    test.set_block(
        &BlockPos::new(1, 1, 9),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(2, 1, 9), &Block::STONE)
        .await?;
    test.set_block(&BlockPos::new(2, 1, 10), inv_torch_id)
        .await?;
    for z in 11..=13 {
        test.set_block_default(&BlockPos::new(2, 1, z), &Block::REDSTONE_WIRE)
            .await?;
    }

    for z in [1, 5, 9, 13] {
        for x in 3..=10 {
            test.set_block_default(&BlockPos::new(x, 1, z), &Block::REDSTONE_WIRE)
                .await?;
        }
    }

    // 4 NOR columns at x=4 (Y0: 00), x=6 (Y1: 01), x=8 (Y2: 10), x=10 (Y3: 11).
    let decoder_cols: [(i32, i32, i32); 4] = [(4, 1, 9), (6, 5, 9), (8, 1, 13), (10, 5, 13)];
    let final_lamps = [
        BlockPos::new(4, 4, 18),
        BlockPos::new(6, 4, 18),
        BlockPos::new(8, 4, 18),
        BlockPos::new(10, 4, 18),
    ];

    for &(x, t1, t2) in &decoder_cols {
        for z in 2..=16 {
            if z == t1 + 2 || z == t2 + 2 {
                continue;
            }
            test.set_block_default(&BlockPos::new(x, 2, z), &Block::STONE)
                .await?;
            test.set_block_default(&BlockPos::new(x, 3, z), &Block::REDSTONE_WIRE)
                .await?;
        }
        for t in [t1, t2] {
            test.set_block(
                &BlockPos::new(x, 1, t + 1),
                rotated(&test, repeater_state(HorizontalFacing::North, 1, false)).await?,
            )
            .await?;
            test.set_block_default(&BlockPos::new(x, 1, t + 2), &Block::STONE)
                .await?;
            test.set_block_default(&BlockPos::new(x, 2, t + 2), &Block::REDSTONE_WIRE)
                .await?;
        }
        test.set_block_default(&BlockPos::new(x, 2, 17), &Block::STONE)
            .await?;
        test.set_block_default(&BlockPos::new(x, 3, 17), &Block::STONE)
            .await?;
        test.set_block(&BlockPos::new(x, 4, 18), lamp_state(false))
            .await?;
        test.set_block(&BlockPos::new(x, 3, 18), inv_torch_id)
            .await?;
    }

    test.start_sequence()
        // 00 -> Y0
        .then_idle(12)
        .then_execute(move |test| async move {
            assert_one_hot(&test, &final_lamps, 0).await?;
            // 01 (A0=1, A1=0) -> Y1
            test.set_block_default(&a0_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(12)
        .then_execute(move |test| async move {
            assert_one_hot(&test, &final_lamps, 1).await?;
            // 10 (A0=0, A1=1) -> Y2
            test.set_air(&a0_pos).await?;
            test.set_block_default(&a1_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(12)
        .then_execute(move |test| async move {
            assert_one_hot(&test, &final_lamps, 2).await?;
            // 11 (A0=1, A1=1) -> Y3
            test.set_block_default(&a0_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(12)
        .then_execute(move |test| async move { assert_one_hot(&test, &final_lamps, 3).await })
        .then_succeed();
    Ok(())
}

/// Vanilla 0-tick sticky piston pulse generator:
/// powering a sticky piston and cutting its power on the same tick via a second piston
/// makes the sticky piston spit out its gold block cleanly.
pub(super) async fn test_redstone_zero_tick_piston_pulse(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 6).await?;
    test.build_floor(7, 6, &Block::STONE).await?;

    // Classic 0-tick generator:
    //   input redstone block at (1,1,2) powers:
    //     - dust(2,1,2) -> powers cut_piston(3,1,2, facing North -> pushes stone(3,1,1) away from (3,1,1)!)
    //     - dust(2,1,1) -> powers stone(3,1,1) -> powers target_piston(4,1,1, facing East) with gold_block(5,1,1)!
    //   Wait: when (1,1,2) turns ON on tick T:
    //     - stone(3,1,1) gets powered -> target_piston(4,1,1) queues extend (block event 0)
    //     - cut_piston(3,1,2) queues extend (block event 0)
    //     - During tick T's block-event phase, cut_piston pushes stone(3,1,1) to (3,1,0), cutting power to
    //       target_piston(4,1,1) on the SAME tick -> target_piston queues retract (b0=2) and spits out gold_block!
    let input_pos = BlockPos::new(1, 1, 2);
    let cut_piston = BlockPos::new(3, 1, 3);
    let conductor = BlockPos::new(3, 1, 2);
    let target_piston = BlockPos::new(4, 1, 2);
    let front_pos = BlockPos::new(5, 1, 2);
    let spat_pos = BlockPos::new(6, 1, 2);

    // Repeater (2,1,2) strongly powers conductor (3,1,2) with TickPriority::High (2 gt),
    // while Comparator (2,1,3) powers cut_piston (3,1,3) with TickPriority::Normal (2 gt).
    // Both fire on the exact same game tick in guaranteed order across all 4 rotations:
    // target_piston queues extend first, then cut_piston pushes conductor away on the same tick.
    test.set_block_default(&BlockPos::new(1, 1, 3), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &BlockPos::new(2, 1, 2),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(
        &BlockPos::new(2, 1, 3),
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&conductor, &Block::STONE).await?;
    test.set_block(
        &cut_piston,
        rotated(&test, piston_state(&Block::PISTON, Facing::North, false)).await?,
    )
    .await?;
    test.set_block(
        &target_piston,
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::East, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&front_pos, &Block::GOLD_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            test.set_block_default(&input_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            // Conductor was pushed to (3,1,1), cutting power on the same tick;
            // sticky target_piston spat out gold_block to (6,1,2) and retracted.
            test.assert_block_present(&BlockPos::new(3, 1, 1), &Block::STONE)
                .await?;
            test.assert_block_present(&front_pos, &Block::AIR).await?;
            test.assert_block_present(&spat_pos, &Block::GOLD_BLOCK)
                .await
        })
        .then_succeed();
    Ok(())
}
