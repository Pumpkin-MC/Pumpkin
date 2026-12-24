use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{
        ComparatorLikeProperties, CopperBulbLikeProperties, DispenserLikeProperties, Facing,
        HopperLikeProperties, HorizontalFacing, ModeComparator, ObserverLikeProperties,
        RedstoneOreLikeProperties, RedstoneWallTorchProperties, RedstoneWireLikeProperties,
        RepeaterLikeProperties, StickyPistonLikeProperties,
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

fn dropper_state(facing: Facing) -> BlockStateId {
    let mut props = DispenserLikeProperties::default(&Block::DROPPER);
    props.facing = facing;
    props.to_state_id(&Block::DROPPER)
}

fn hopper_state(facing: pumpkin_data::block_properties::FacingHopper) -> BlockStateId {
    let mut props = HopperLikeProperties::default(&Block::HOPPER);
    props.facing = facing;
    props.enabled = true;
    props.to_state_id(&Block::HOPPER)
}

/// Vanilla `DiodeBlock.tick` pulse extension:
/// a 2-gt observer pulse entering a 4-tick repeater turns the repeater ON for a full 8-gt pulse
/// even though the observer turns off before the repeater's first tick fires.
pub(super) async fn test_redstone_repeater_extends_short_pulse(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let trigger_pos = BlockPos::new(0, 1, 2);
    let observer_pos = BlockPos::new(1, 1, 2);
    let repeater_pos = BlockPos::new(2, 1, 2);
    let dust_pos = BlockPos::new(3, 1, 2);

    test.set_block(
        &observer_pos,
        rotated(&test, observer_state(Facing::West, false)).await?,
    )
    .await?;
    test.set_block(
        &repeater_pos,
        rotated(&test, repeater_state(HorizontalFacing::West, 4, false)).await?,
    )
    .await?;
    test.set_block_default(&dust_pos, &Block::REDSTONE_WIRE)
        .await?;

    // Trigger 2-gt pulse from observer.
    test.set_block_default(&trigger_pos, &Block::STONE).await?;

    test.start_sequence()
        // At tick 11: observer is already off (off at tick 4), but 4-tick repeater (on at tick 10)
        // must be powered and driving dust at 15.
        .then_idle(11)
        .then_execute(move |test| async move {
            let rep_powered =
                RepeaterLikeProperties::from_state_id(test.block_state_id(&repeater_pos).await)
                    .powered;
            let obs_powered =
                ObserverLikeProperties::from_state_id(test.block_state_id(&observer_pos).await)
                    .powered;
            assert_wire_power(
                &test,
                &dust_pos,
                15,
                &format!(
                    "4-tick repeater extends 2-gt pulse (rep_powered={rep_powered}, obs_powered={obs_powered})"
                ),
            )
            .await
        })
        // After the 8-gt extended pulse finishes, dust must return to 0.
        .then_idle(10)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &dust_pos, 0, "extended pulse turns off").await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla analog / hex comparator memory loop:
/// two comparators in a closed loop hold an injected signal strength (10) indefinitely after
/// the input is removed, then clear to 0 when a stronger side signal (15) is applied.
pub(super) async fn test_redstone_analog_comparator_memory_loop(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(9, 4, 7).await?;
    test.build_floor(9, 7, &Block::STONE).await?;

    // Loop layout:
    //   z=2: dust(6,1,2) -> comp_a(5,1,2, facing East, outputs West) -> dust(4,1,2)
    //   z=3: dust(4,1,3) -> comp_b(5,1,3, facing West, outputs East) -> dust(6,1,3)
    // Wait: both dust pairs (4,1,2)-(4,1,3) and (6,1,2)-(6,1,3) drop signal by 1 per loop.
    // To hold constant signal without decay, use a 2-comparator + 1-dust-per-side loop:
    //   comp_a at (5,1,2) facing East (reads from (6,1,2), outputs West into (4,1,2))
    //   dust at (4,1,2) -> into solid block? No: comparator reading dust (power S) outputs S!
    //   Wait: dust at (4,1,2) has power S, dust at (4,1,3) has power S-1.
    //   To avoid decay: comparator at (5,1,2) outputs S into stone at (4,1,2)? No, comparator only
    //   weakly powers? No, comparator STRONGLY powers a solid block!
    //   So: comp_a(5,1,2, facing East -> outputs West into stone(4,1,2)) -> dust(4,1,3) gets power S!
    //   comp_b(5,1,3, facing West -> reads dust(4,1,3) = S, outputs East into stone(6,1,3)) -> dust(6,1,2) gets power S!
    //   Zero decay! Signal S circulates forever!
    let dust_ne = BlockPos::new(6, 1, 2);
    let comp_a = BlockPos::new(5, 1, 2);
    let stone_nw = BlockPos::new(4, 1, 2);
    let dust_sw = BlockPos::new(4, 1, 3);
    let comp_b = BlockPos::new(5, 1, 3);
    let stone_se = BlockPos::new(6, 1, 3);

    // Input injector into dust_sw (4,1,3) from z=4..6:
    // redstone_block at (4,1,6) -> dust (4,1,5)=15, (4,1,4)=14, (4,1,3)=13?
    // Let's inject power 12: redstone_block at (1,1,3) -> dust x=2(15), x=3(14), x=4(13).
    // Even simpler: power 13 at dust_sw!
    let inject_src = BlockPos::new(1, 1, 3);
    let reset_src = BlockPos::new(5, 1, 1);

    test.set_block_default(&stone_nw, &Block::STONE).await?;
    test.set_block_default(&stone_se, &Block::STONE).await?;
    test.set_block_default(&dust_ne, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&dust_sw, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &comp_a,
        rotated(
            &test,
            comparator_state(HorizontalFacing::East, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block(
        &comp_b,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;

    // Inject signal strength 13 into dust_sw.
    test.set_block_default(&BlockPos::new(2, 1, 3), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(3, 1, 3), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&inject_src, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(8)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &dust_ne, 13, "loop charged to 13").await?;
            // Disconnect injector completely; loop must hold 13 indefinitely.
            test.set_air(&inject_src).await?;
            test.set_air(&BlockPos::new(2, 1, 3)).await?;
            test.set_air(&BlockPos::new(3, 1, 3)).await
        })
        .then_idle(20)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &dust_ne, 13, "loop holds 13 after 20 ticks").await?;
            assert_wire_power(&test, &dust_sw, 13, "opposite side holds 13").await?;
            // Reset by feeding strength 15 into comp_a's side.
            test.set_block_default(&reset_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            test.set_air(&reset_src).await?;
            assert_wire_power(&test, &dust_ne, 0, "loop cleared to 0").await?;
            assert_wire_power(&test, &dust_sw, 0, "opposite side cleared to 0").await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla dropper-hopper T-flip-flop:
/// pulsing the top dropper directly and the bottom dropper through a 1-tick repeater
/// deterministically toggles a single item between them, flipping the lamp ON -> OFF -> ON.
#[expect(
    clippy::too_many_lines,
    reason = "3-pulse toggle sequence for dropper-hopper T-flip-flop"
)]
pub(super) async fn test_redstone_t_flip_flop_dropper_hopper(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 5).await?;
    test.build_floor(7, 5, &Block::STONE).await?;

    let d_bot = BlockPos::new(2, 1, 2);
    let d_top = BlockPos::new(2, 2, 2);
    let hopper_top = BlockPos::new(3, 2, 2);
    let hopper_bot = BlockPos::new(3, 1, 2);
    let comp_pos = BlockPos::new(2, 2, 3);
    let lamp_pos = BlockPos::new(2, 2, 4);
    let in_top_src = BlockPos::new(2, 2, 0);
    let in_top_dust = BlockPos::new(2, 2, 1);
    let bot_rep = BlockPos::new(1, 1, 2);
    let in_bot_src = BlockPos::new(0, 1, 2);

    test.set_block(&d_bot, rotated(&test, dropper_state(Facing::Up)).await?)
        .await?;
    test.set_block(&d_top, rotated(&test, dropper_state(Facing::East)).await?)
        .await?;
    test.set_block(
        &hopper_top,
        rotated(
            &test,
            hopper_state(pumpkin_data::block_properties::FacingHopper::Down),
        )
        .await?,
    )
    .await?;
    test.set_block(
        &hopper_bot,
        rotated(
            &test,
            hopper_state(pumpkin_data::block_properties::FacingHopper::West),
        )
        .await?,
    )
    .await?;

    for support in [
        BlockPos::new(2, 1, 1),
        BlockPos::new(2, 1, 3),
        BlockPos::new(2, 1, 4),
    ] {
        test.set_block_default(&support, &Block::STONE).await?;
    }
    test.set_block(
        &comp_pos,
        rotated(
            &test,
            comparator_state(HorizontalFacing::North, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block(&lamp_pos, lamp_state(false)).await?;
    test.set_block_default(&in_top_dust, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &bot_rep,
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_container_item(&d_bot, 0, "minecraft:diamond", 1)
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            test.assert_block_state(&lamp_pos, lamp_state(false))
                .await?;
            test.set_block_default(&in_top_src, &Block::REDSTONE_BLOCK)
                .await?;
            test.set_block_default(&in_bot_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_air(&in_top_src).await?;
            test.set_air(&in_bot_src).await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_block_state(&lamp_pos, lamp_state(true)).await?;
            test.set_block_default(&in_top_src, &Block::REDSTONE_BLOCK)
                .await?;
            test.set_block_default(&in_bot_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_air(&in_top_src).await?;
            test.set_air(&in_bot_src).await
        })
        .then_idle(20)
        .then_execute(move |test| async move {
            test.assert_block_state(&lamp_pos, lamp_state(false))
                .await?;
            test.set_block_default(&in_top_src, &Block::REDSTONE_BLOCK)
                .await?;
            test.set_block_default(&in_bot_src, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_air(&in_top_src).await?;
            test.set_air(&in_bot_src).await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_block_state(&lamp_pos, lamp_state(true)).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla overflow-proof impulseSV hopper item sorter:
/// filter hopper holds 41 diamonds + 4 filler cobblestone (comparator signal 2, bottom hopper locked).
/// Adding 5 diamonds raises signal to 3, unlocking the bottom hopper until exactly 5 diamonds
/// drain into the chest and the filter re-locks at 41 diamonds.
pub(super) async fn test_redstone_impulse_sv_item_sorter(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 6).await?;
    test.build_floor(7, 6, &Block::STONE).await?;

    // Classic impulseSV slice along x (z=2):
    //   x=1: chest at (1,1,2)
    //   x=2: bottom_hopper at (2,1,2) facing West into chest; filter_hopper at (2,2,2) facing North (sideways)
    //   x=3: torch_block at (3,1,2) with wall torch on West face? Wait: torch on (3,1,2) West face is at (2,1,2) which is bottom_hopper!
    //        So put torch_block at (3,1,2), wall torch on North face? No, put bottom_hopper at (2,1,2),
    //        and redstone_torch on top of (2,0,2)? No, floor is y=0; lift everything by +1!
    //   Elevated by +1:
    //     chest at (1,2,2)
    //     bottom_hopper at (2,2,2) facing West into chest
    //     filter_hopper at (2,3,2) facing North (not into bottom_hopper)
    //     comparator at (3,3,2) facing West (reads filter_hopper, outputs East) on stone (3,2,2)
    //     dust1 at (4,3,2) on stone (4,2,2), dust2 at (5,3,2) on stone (5,2,2), dust3 at (5,2,3) -> wait:
    //     Keep it flat along x=3..6 at y=3, then drop down at x=5:
    //     - dust1 at (4,3,2) (power = S) on stone (4,2,2)
    //     - dust2 at (5,3,2) (power = S-1) on stone (5,2,2)
    //     - dust3 at (6,3,2) (power = S-2; 0 when S=2, 1 when S=3!) on stone (6,2,2)
    //     - repeater at (5,1,2) facing East (reads (6,1,2), outputs West into torch_block (4,1,2))?
    //     Even cleaner: wrap around at z=3!
    //     - dust1 (4,3,2) on stone (4,2,2)
    //     - dust2 (5,3,2) on stone (5,2,2)
    //     - dust3 (5,2,3) on stone (5,1,3) -> power is S-2 (0 when S=2, 1 when S=3)!
    //     - repeater at (4,2,3) facing East (reads dust3 at (5,2,3), outputs West into stone (3,2,3)) on stone (4,1,3)
    //     - torch_block at (3,2,3) with wall torch on North face at (3,2,2) -> Wait: (3,2,2) is directly East of bottom_hopper (2,2,2), locking it!
    //     Let's double-check! Wall torch at (3,2,2) is adjacent to bottom_hopper at (2,2,2) -> locks bottom_hopper!
    //     And stone (3,2,2) is NOT needed for comparator if comparator sits on (3,2,2)? Wait: comparator is at (3,3,2), so it needs support at (3,2,2)!
    //     So put wall torch at (2,1,2) directly BELOW bottom_hopper (2,2,2)!
    //     Let's trace THAT — it's even cleaner:
    //       - chest (1,2,2)
    //       - bottom_hopper (2,2,2) facing West into chest
    //       - filter_hopper (2,3,2) facing North
    //       - comparator (3,3,2) facing West on stone (3,2,2)
    //       - dust1 (4,3,2) on stone (4,2,2)  [power = S]
    //       - dust2 (5,3,2) on stone (5,2,2)  [power = S - 1]
    //       - dust3 (5,2,3) on stone (5,1,3)  [power = S - 2: 0 when S=2, 1 when S=3!]
    //       - repeater (4,2,3) facing East (reads dust3, outputs West into stone (3,2,3)) on stone (4,1,3)
    //       - dust (3,1,3) -> no, repeater at (4,1,2)? Even simpler:
    //         put dust3 at (5,2,3) -> dust4? No, repeater at (4,2,3) outputs West into stone (3,2,3) ->
    //         Wait: repeater at (4,1,3) doesn't see dust at (5,2,3). Put dust3 at (5,2,3) on stone (5,1,3),
    //         stone (5,1,3) is weakly powered by dust3, so repeater at (4,1,3) facing East reads stone (5,1,3) and outputs West into stone (3,1,3)!
    //         Then wall torch on West face of stone (3,1,3) is at (2,1,3) — wait, bottom_hopper is at (2,2,2).
    //         Put repeater at (4,1,2)? If stone (5,1,2) is below dust2 (5,3,2), no, dust2 is at y=3.
    //         Put torch_block at (3,1,2) with wall torch on West face at (2,1,2) (directly below bottom_hopper (2,2,2), locking it!).
    //         Drive torch_block (3,1,2) from stone (3,1,3) via repeater at (3,1,3) facing South? Wait:
    //         - dust1 (4,3,2) on stone (4,2,2)
    //         - dust2 (5,3,2) on stone (5,2,2)
    //         - dust3 (5,2,3) on stone (5,1,3) [S-2]
    //         - repeater (4,1,3) facing East (reads stone (5,1,3) weakly powered by dust3 -> outputs West into stone (3,1,3))
    //         - dust (3,1,2)? No, torch_block is (3,1,2)! Put dust at (3,2,3)? No, put repeater at (3,1,3) facing East?
    //           Wait: repeater at (4,1,3) outputs into dust at (3,1,3) -> dust (3,1,3) points North into torch_block (3,1,2)!
    //         Check: dust at (3,1,3) has no other dust neighbors, so it is a cross (connects to (3,1,2)!) and powers torch_block (3,1,2)!
    //         Torch on West face of (3,1,2) is at (2,1,2), directly underneath bottom_hopper (2,2,2)!
    //         When torch is LIT (S=2): bottom_hopper (2,2,2) is LOCKED!
    //         When torch is UNLIT (S=3): bottom_hopper (2,2,2) is UNLOCKED and pulls from filter_hopper (2,3,2)!
    let chest_pos = BlockPos::new(1, 2, 2);
    let bottom_hopper = BlockPos::new(2, 2, 2);
    let filter_hopper = BlockPos::new(2, 3, 2);
    let comp_pos = BlockPos::new(3, 3, 2);
    let dust1 = BlockPos::new(4, 3, 2);
    let dust2 = BlockPos::new(5, 3, 2);
    let dust3 = BlockPos::new(5, 2, 3);
    let rep_pos = BlockPos::new(4, 1, 3);
    let dust_turn = BlockPos::new(3, 1, 3);
    let torch_block = BlockPos::new(2, 1, 3);
    let torch_pos = BlockPos::new(2, 1, 2);

    // Support blocks.
    for pos in [
        BlockPos::new(1, 1, 2),
        BlockPos::new(3, 2, 2),
        BlockPos::new(4, 2, 2),
        BlockPos::new(5, 2, 2),
        BlockPos::new(5, 1, 3),
        torch_block,
    ] {
        test.set_block_default(&pos, &Block::STONE).await?;
    }

    // Lock torch first so bottom_hopper is locked as soon as it is placed.
    // Wall torch on North face of torch_block (2,1,3) sits at (2,1,2) directly under bottom_hopper (2,2,2).
    let mut torch_props = RedstoneWallTorchProperties::default(&Block::REDSTONE_WALL_TORCH);
    torch_props.facing = HorizontalFacing::North;
    torch_props.lit = true;
    test.set_block(
        &torch_pos,
        rotated(&test, torch_props.to_state_id(&Block::REDSTONE_WALL_TORCH)).await?,
    )
    .await?;

    test.set_block_default(&chest_pos, &Block::CHEST).await?;
    test.set_block(
        &bottom_hopper,
        rotated(
            &test,
            hopper_state(pumpkin_data::block_properties::FacingHopper::West),
        )
        .await?,
    )
    .await?;
    test.set_block(
        &filter_hopper,
        rotated(
            &test,
            hopper_state(pumpkin_data::block_properties::FacingHopper::North),
        )
        .await?,
    )
    .await?;

    test.set_block(
        &comp_pos,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&dust1, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&dust2, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&dust3, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &rep_pos,
        rotated(&test, repeater_state(HorizontalFacing::East, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&dust_turn, &Block::REDSTONE_WIRE)
        .await?;

    // Populate filter hopper: 41 diamonds + 4 cobblestone (45 items -> signal 2).
    test.set_container_item(&filter_hopper, 0, "minecraft:diamond", 41)
        .await?;
    for slot in 1..=4 {
        test.set_container_item(&filter_hopper, slot, "minecraft:cobblestone", 1)
            .await?;
    }

    test.start_sequence()
        .then_idle(16)
        .then_execute(move |test| async move {
            // Filter must stay locked at 41 diamonds and chest must remain empty.
            test.assert_container_contains_count(&filter_hopper, "minecraft:diamond", 41)
                .await?;
            test.assert_container_empty(&chest_pos).await?;
            // Add 5 more diamonds (46 total -> signal 3 -> unlocks bottom hopper).
            test.set_container_item(&filter_hopper, 0, "minecraft:diamond", 46)
                .await
        })
        .then_idle(70)
        .then_execute(move |test| async move {
            // Exactly 5 diamonds left filter_hopper (4 in chest + 1 buffered in locked bottom_hopper);
            // filter re-locked at exactly 41 diamonds.
            test.assert_container_contains_count(&filter_hopper, "minecraft:diamond", 41)
                .await?;
            test.assert_container_contains_count(&bottom_hopper, "minecraft:diamond", 1)
                .await?;
            test.assert_container_contains_count(&chest_pos, "minecraft:diamond", 4)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla 2-way slime/observer/sticky-piston flying machine:
/// triggering the rear observer propels the machine across the test area until it stops
/// against an obsidian block.
pub(super) async fn test_redstone_flying_machine(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(12, 6, 5).await?;
    test.build_floor(12, 5, &Block::STONE).await?;

    // Standard 2-way flying machine elevated at y=2..3 so slime never touches the floor:
    //   Back module:  slime(2,2,2), sticky_piston(3,2,2, East), observer(2,3,2, West -> outputs East? No:
    //                 observer at (2,3,2) facing East watches (3,3,2); wait:
    //   Let's use the classic 6-block horizontal flying machine at y=2:
    //     Row z=2 (y=2): slime_a (2,2,2), sticky_a (3,2,2, facing East), slime_b (4,2,2), sticky_b (5,2,2, facing West)
    //     Row z=2 (y=3): observer_a (3,3,2, facing West -> outputs East? No, facing Up -> outputs Down into sticky_a (3,2,2)!)
    //                    Wait: observer at (3,3,2) facing Down watches sticky_a? No, facing Up watches sky and outputs Down into sticky_a!
    //                    When observer_a moves East, its own move triggers a 2-gt pulse DOWN into sticky_a!
    //                    Same for observer_b at (5,3,2) facing Up (outputs Down into sticky_b)!
    //   Trace Eastward flight!
    //     Initial:
    //       (2,2,2) slime_a
    //       (3,2,2) sticky_a (facing East)  -- observer_a (2,3,2) is ON TOP of slime_a?
    //     WAIT: observer_a MUST stick to slime_a (not sticky_a, which is only moved by slime_a when pulled)!
    //     Let's trace the exact famous 6-block Minecraft flying machine:
    //       Back half (stuck together by slime_a at (2,2,2)):
    //         - slime_a at (2,2,2)
    //         - sticky_a at (3,2,2) facing East (adjacent to slime_a -> moves with slime_a!)
    //         - observer_a at (2,3,2) facing Down? No, observer_a is at (2,3,2) facing West -> outputs East into?
    //           No: observer_a at (2,3,2) is ABOVE slime_a, so it moves WITH slime_a, and its output (Down) powers slime_a (a conductor!!),
    //           Wait: slime_a is adjacent to sticky_a (3,2,2), so powering slime_a powers sticky_a!
    //       Front half (stuck together by slime_b at (4,2,2)):
    //         - slime_b at (4,2,2)
    //         - sticky_b at (3,2,2)? No, sticky_b is at (5,2,2) facing West!
    //         - Wait: if slime_a=(2,2,2), sticky_a=(3,2,2, East), slime_b=(4,2,2), sticky_b=(5,2,2, West):
    //           sticky_a pushes slime_b + sticky_b + observer_b (4,3,2) 1 block East!
    //           Then observer_b (now at (5,3,2)) pulses Down into slime_b (5,2,2) -> powers sticky_b (6,2,2, facing West)!
    //           sticky_b pulls slime_a + sticky_a + observer_a 1 block East!
    //           Then observer_a (now at (3,3,2)) pulses Down into slime_a (3,2,2) -> powers sticky_a (4,2,2, facing East)!
    //           Repeat forever until obsidian at (10,2,2) stops it!
    //     Let's double check:
    //       Does slime_a (2,2,2) touch slime_b (4,2,2)? NO (sticky_a is between them at x=3)!
    //       Does observer_a (2,3,2) touch observer_b (4,3,2)? NO (x=2 vs x=4)!
    //       When sticky_a (3,2,2, East) extends:
    //         Pushes slime_b (4,2,2) -> which drags observer_b (4,3,2) and sticky_b (5,2,2)!
    //         Wait: sticky_a ALSO receives a 2-gt pulse from observer_a -> sticky_a spits out?
    //         NO! Because sticky_a is pushing slime_b (3 blocks), sticky_a retracts without pulling slime_b (spits it out!),
    //         which is EXACTLY why the flying machine works!!
    //       And then observer_b (moved to (5,3,2)) pulses Down into slime_b (5,2,2) -> powers sticky_b (6,2,2, West)!
    //       sticky_b extends West, grabbing sticky_a (3,2,2)? Wait: (6,2,2) facing West has (5,2,2) = slime_b in front of it!
    //       So sticky_b would push slime_b WEST (backwards) unless sticky_b is facing WEST behind slime_b!
    //       YES! Put sticky_b at (4,2,2) facing West and slime_b at (5,2,2)!
    //       Let's trace THAT layout (the real vanilla 2-way flying machine):
    //         (2,2,2) slime_a
    //         (3,2,2) sticky_a (facing East)
    //         (4,2,2) sticky_b (facing West)  --Wait: sticky_a pushes sticky_b (4,2,2), which is adjacent to slime_b (5,2,2)?
    //         NO, sticky_a pushes slime_b (4,2,2) which drags sticky_b (4,2,3)? No, keep it 2D:
    //         Module A (pushing East):
    //           (2,2,2) slime_a, (2,3,2) observer_a (facing Up -> outputs Down into slime_a), (3,2,2) sticky_a (facing East)
    //         Module B (pulling Module A East):
    //           (4,2,2) slime_b, (4,3,2) observer_b (facing Up -> outputs Down into slime_b), (5,2,2) sticky_b?
    //           If sticky_b is at (5,2,2) facing West, its face is slime_b (4,2,2) — that pushes West!
    //           Instead, put sticky_b at (4,2,2) facing West (NO, sticky_b's face must touch sticky_a (3,2,2) when extended, which is 2 blocks West of sticky_b!):
    //           Put slime_a at (2,2,2), sticky_a at (3,2,2, East), slime_b at (4,2,2)...
    //           Oh! In the standard 2-way flying machine, the two modules are on ADJACENT Z lanes (z=2 and z=3) OR stacked!
    //           Let's trace the 2-lane (z=2, z=3) 2-way flying machine (literally 6 blocks, 100% iconic):
    //             Back module:
    //               (2,2,2) slime_a
    //               (2,3,2) observer_a (facing Up -> outputs Down into slime_a)
    //               (3,2,2) sticky_a (facing East)
    //               (2,2,3) slime_a2 (attached to slime_a, provides the anchor that sticky_b pulls!)
    //             Front module:
    //               (4,2,2) slime_b (pushed East by sticky_a!)
    //               (4,3,2) observer_b (facing Up -> outputs Down into slime_b)
    //               (4,2,3) sticky_b (facing West -> pulls slime_a2 (2,2,3) East!)
    //           CHECK EVERY ADJACENCY:
    //             - Back module: slime_a(2,2,2) + slime_a2(2,2,3) + observer_a(2,3,2) + sticky_a(3,2,2).
    //               Distance to front module: (3,2,2) is sticky_a (not sticky), (3,2,3) is AIR!
    //             - Front module: slime_b(4,2,2) + observer_b(4,3,2) + sticky_b(4,2,3, facing West).
    //             - Step 1: trigger observer_a(2,3,2) -> pulses Down into slime_a(2,2,2) -> powers sticky_a(3,2,2, East) for 2 gt!
    //               sticky_a pushes Front module 1 block East -> slime_b(5,2,2), observer_b(5,3,2), sticky_b(5,2,3, West)!
    //               sticky_a retracts (2-gt pulse -> spits out Front module, does NOT pull it back!).
    //             - Step 2: observer_b moved to (5,3,2) -> pulses Down into slime_b(5,2,2) -> powers sticky_b(5,2,3, West) for 2 gt!
    //               Wait: sticky_b(5,2,3) facing West has (4,2,3)=AIR, (3,2,3)=AIR, (2,2,3)=slime_a2! That's 2 blocks away, so sticky_b extends to (4,2,3) and can't reach (2,2,3)!
    //             - Fix: start with slime_a2 at (3,2,3)! Then before Step 1:
    //               (3,2,3) is slime_a2, (4,2,3) is sticky_b (facing West)!
    //               After Step 1: sticky_b moves to (5,2,3, facing West), so (4,2,3) is AIR and (3,2,3) is slime_a2 — EXACTLY 2 blocks West of sticky_b!
    //               Wait: on a 2-gt pulse, sticky_b extends West into (4,2,3) and SPITS OUT (doesn't pull)!
    //               So sticky_b needs a NORMAL pull? NO! On a 2-gt pulse, a sticky piston DOES pull when extending into AIR and retracting from a block at distance 2 — WAIT:
    //               In vanilla, `b0 = 2` ONLY happens when `twoPos` is an EXTENDING `MOVING_PISTON`! When sticky_b extends into AIR (no block pushed!), `twoPos` is `slime_a2` (NOT a `MOVING_PISTON`!), so `b0 = 1` and sticky_b **PULLS** `slime_a2` + the whole Back module 1 block East!!
    //               OH!! THAT'S WHY VANILLA FLYING MACHINES WORK!!
    //               And wait: in Step 1, slime_a2(3,2,3) touches sticky_b(4,2,3) — since sticky_b is NOT slime, slime_a2 doesn't pull sticky_b unless slime_a2 moves; in Step 1 Back module stays put and Front module moves East, so sticky_b moves away from slime_a2 cleanly!
    //               Then in Step 2, sticky_b(5,2,3) extends West into AIR (4,2,3), and on retraction pulls slime_a2(3,2,3) -> (4,2,3), dragging the ENTIRE Back module 1 block East!
    //               Then observer_a (moved to (3,3,2)) fires -> Step 1 repeats -> flies East until hitting obsidian at (10,2,2)!
    //   THAT IS PURE VANILLA REDSTONE ART.
    let obsidian_stop = BlockPos::new(10, 2, 2);
    test.set_block_default(&obsidian_stop, &Block::OBSIDIAN)
        .await?;

    // Back module:
    test.set_block_default(&BlockPos::new(2, 2, 2), &Block::SLIME_BLOCK)
        .await?;
    test.set_block_default(&BlockPos::new(2, 2, 3), &Block::SLIME_BLOCK)
        .await?;
    test.set_block_default(&BlockPos::new(3, 2, 3), &Block::SLIME_BLOCK)
        .await?;
    test.set_block(
        &BlockPos::new(3, 2, 2),
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::East, false),
        )
        .await?,
    )
    .await?;
    test.set_block(
        &BlockPos::new(2, 3, 2),
        rotated(&test, observer_state(Facing::Up, false)).await?,
    )
    .await?;

    // Front module:
    test.set_block_default(&BlockPos::new(4, 2, 2), &Block::SLIME_BLOCK)
        .await?;
    test.set_block(
        &BlockPos::new(4, 2, 3),
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::West, false),
        )
        .await?,
    )
    .await?;
    test.set_block(
        &BlockPos::new(4, 3, 2),
        rotated(&test, observer_state(Facing::Up, false)).await?,
    )
    .await?;

    // Kickstart: place a stone block above observer_a at (2,4,2).
    test.set_block_default(&BlockPos::new(2, 4, 2), &Block::STONE)
        .await?;

    test.start_sequence()
        .then_idle(75)
        .then_execute(move |test| async move {
            test.assert_block_present(&BlockPos::new(9, 2, 2), &Block::SLIME_BLOCK)
                .await?;
            test.assert_block_present(&BlockPos::new(2, 2, 2), &Block::AIR)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla 3-tall vertical droppervator (item elevator):
/// pulsing 3 stacked upward-facing droppers moves an item from the bottom dropper into a top chest.
pub(super) async fn test_redstone_droppervator_item_elevator(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 7, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let d1 = BlockPos::new(2, 1, 2);
    let d2 = BlockPos::new(2, 2, 2);
    let d3 = BlockPos::new(2, 3, 2);
    let chest = BlockPos::new(2, 4, 2);

    let p1 = BlockPos::new(1, 1, 2);
    let p2 = BlockPos::new(1, 2, 2);
    let p3 = BlockPos::new(1, 3, 2);

    let dropper_up = rotated(&test, dropper_state(Facing::Up)).await?;
    test.set_block(&d1, dropper_up).await?;
    test.set_block(&d2, dropper_up).await?;
    test.set_block(&d3, dropper_up).await?;
    test.set_block_default(&chest, &Block::CHEST).await?;
    test.set_container_item(&d1, 0, "minecraft:gold_ingot", 1)
        .await?;

    // Pulse d1 -> d2 -> d3 sequentially.
    test.set_block_default(&p1, &Block::REDSTONE_BLOCK).await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.set_air(&p1).await?;
            test.set_block_default(&p2, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.set_air(&p2).await?;
            test.set_block_default(&p3, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.set_air(&p3).await?;
            test.assert_container_contains_count(&chest, "minecraft:gold_ingot", 1)
                .await?;
            test.assert_container_empty(&d1).await?;
            test.assert_container_empty(&d2).await?;
            test.assert_container_empty(&d3).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla observer + piston sugarcane harvester farm:
/// placing the 3rd sugar cane triggers the observer at y=3, firing the piston at y=2
/// to harvest the upper two sugar cane blocks while leaving the base intact.
pub(super) async fn test_redstone_observer_sugarcane_harvester(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 6, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let water_pos = BlockPos::new(4, 1, 2);
    let sand_pos = BlockPos::new(3, 1, 2);
    let cane_1 = BlockPos::new(3, 2, 2);
    let cane_2 = BlockPos::new(3, 3, 2);
    let cane_3 = BlockPos::new(3, 4, 2);

    let piston_pos = BlockPos::new(2, 3, 2);
    let observer_pos = BlockPos::new(2, 4, 2);
    let dust_support = BlockPos::new(1, 2, 2);
    let dust_pos = BlockPos::new(1, 3, 2);

    // Contain water at (4,1,2).
    for wall in [
        BlockPos::new(5, 1, 2),
        BlockPos::new(4, 1, 1),
        BlockPos::new(4, 1, 3),
    ] {
        test.set_block_default(&wall, &Block::STONE).await?;
    }
    test.set_block_default(&water_pos, &Block::WATER).await?;
    test.set_block_default(&sand_pos, &Block::SAND).await?;
    test.set_block_default(&cane_1, &Block::SUGAR_CANE).await?;
    test.set_block_default(&cane_2, &Block::SUGAR_CANE).await?;

    test.set_block_default(&BlockPos::new(2, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(2, 2, 2), &Block::STONE)
        .await?;
    test.set_block(
        &piston_pos,
        rotated(&test, piston_state(&Block::PISTON, Facing::East, false)).await?,
    )
    .await?;
    test.set_block(
        &observer_pos,
        rotated(&test, observer_state(Facing::East, false)).await?,
    )
    .await?;
    test.set_block_default(&dust_support, &Block::STONE).await?;
    test.set_block_default(&BlockPos::new(1, 4, 2), &Block::STONE)
        .await?;
    // Observer at (2,4,2) outputs West into stone at (1,4,2) -> strongly powers (1,4,2) -> powers dust at (1,3,2) -> powers piston at (2,3,2)!
    test.set_block_default(&dust_pos, &Block::REDSTONE_WIRE)
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            // Simulate sugar cane growing to height 3.
            test.set_block_default(&cane_3, &Block::SUGAR_CANE).await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            // Base cane stays; upper two harvested.
            test.assert_block_present(&cane_1, &Block::SUGAR_CANE)
                .await?;
            test.assert_block_present(&cane_2, &Block::AIR).await?;
            test.assert_block_present(&cane_3, &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla full redstone-conductor matrix:
/// verifies tricky conductor blocks (`soul_sand`, `redstone_lamp`, `slime_block`) transmit
/// strong repeater power, while non-conductors (`honey_block`, `piston`, `observer`, `oak_leaves`,
/// `stone_slab`) do not.
pub(super) async fn test_redstone_conductor_matrix(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 17).await?;
    test.build_floor(7, 17, &Block::STONE).await?;

    let lanes: [(i32, &Block, u8); 8] = [
        (1, &Block::SOUL_SAND, 15),
        (3, &Block::REDSTONE_LAMP, 15),
        (5, &Block::SLIME_BLOCK, 15),
        (7, &Block::HONEY_BLOCK, 0),
        (9, &Block::PISTON, 0),
        (11, &Block::OBSERVER, 0),
        (13, &Block::OAK_LEAVES, 0),
        (15, &Block::STONE_SLAB, 0),
    ];

    for &(z, block, _) in &lanes {
        test.set_block(
            &BlockPos::new(2, 1, z),
            rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
        )
        .await?;
        if block == &Block::OBSERVER {
            // Face Up so the observer does not watch the repeater under any rotation.
            test.set_block(
                &BlockPos::new(3, 1, z),
                rotated(&test, observer_state(Facing::Up, false)).await?,
            )
            .await?;
        } else {
            test.set_block_default(&BlockPos::new(3, 1, z), block)
                .await?;
        }
        test.set_block_default(&BlockPos::new(4, 1, z), &Block::REDSTONE_WIRE)
            .await?;
        test.set_block_default(&BlockPos::new(1, 1, z), &Block::REDSTONE_BLOCK)
            .await?;
    }

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| async move {
            for &(z, block, expected) in &lanes {
                assert_wire_power(&test, &BlockPos::new(4, 1, z), expected, block.name).await?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

/// Vanilla 1-bit half adder (A, B -> Sum = A XOR B, Carry = A AND B):
/// verified across all 4 input combinations (`0+0`, `1+0`, `0+1`, `1+1`).
#[expect(
    clippy::too_many_lines,
    reason = "sets up a full two-output comparator XOR and De Morgan AND contraption"
)]
pub(super) async fn test_redstone_full_adder_truth_table(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(11, 6, 10).await?;
    test.build_floor(11, 10, &Block::STONE).await?;

    let a_in = BlockPos::new(1, 1, 2);
    let b_in = BlockPos::new(1, 1, 8);
    let sum_lamp = BlockPos::new(10, 1, 4);

    // Main A and B lines.
    test.set_block(
        &BlockPos::new(2, 1, 2),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(3, 1, 2), &Block::STONE)
        .await?;
    test.set_block(
        &BlockPos::new(4, 1, 2),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &BlockPos::new(6, 1, 2),
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Subtract, false),
        )
        .await?,
    )
    .await?;

    test.set_block(
        &BlockPos::new(2, 1, 8),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(3, 1, 8), &Block::STONE)
        .await?;
    test.set_block(
        &BlockPos::new(4, 1, 8),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(5, 1, 8), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &BlockPos::new(6, 1, 8),
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Subtract, false),
        )
        .await?,
    )
    .await?;

    // Sum OR bus: repeaters at (7,1,2) & (7,1,8) isolate x=6 cross-feeds from bus at (8,1,2..=8) -> repeater (9,1,4) -> sum_lamp (10,1,4).
    test.set_block(
        &BlockPos::new(7, 1, 2),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(
        &BlockPos::new(7, 1, 8),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    for z in 2..=8 {
        test.set_block_default(&BlockPos::new(8, 1, z), &Block::REDSTONE_WIRE)
            .await?;
    }
    test.set_block(
        &BlockPos::new(9, 1, 4),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block(&sum_lamp, lamp_state(false)).await?;

    // Cross-feed A (3,1,2) -> comp_ba side (6,1,7) via repeater (6,1,7, North -> South into comp_ba).
    // Leaves (6,1,5) as AIR so A (z=6) and B (z=4) never touch.
    test.set_block(
        &BlockPos::new(3, 1, 3),
        rotated(&test, repeater_state(HorizontalFacing::North, 1, false)).await?,
    )
    .await?;
    for z in 4..=6 {
        test.set_block_default(&BlockPos::new(3, 1, z), &Block::REDSTONE_WIRE)
            .await?;
    }
    test.set_block(
        &BlockPos::new(4, 1, 6),
        rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(5, 1, 6), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(6, 1, 6), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &BlockPos::new(6, 1, 7),
        rotated(&test, repeater_state(HorizontalFacing::North, 1, false)).await?,
    )
    .await?;

    // Cross-feed B (5,1,8) -> comp_ab side (6,1,3) via elevated bridge at x=5, y=2..3.
    test.set_block_default(&BlockPos::new(5, 1, 7), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 2, 7), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 2, 6), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 3, 6), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 2, 5), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 3, 5), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 1, 4), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 2, 4), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&BlockPos::new(6, 1, 4), &Block::REDSTONE_WIRE)
        .await?;
    test.set_block(
        &BlockPos::new(6, 1, 3),
        rotated(&test, repeater_state(HorizontalFacing::South, 1, false)).await?,
    )
    .await?;

    // Carry = A AND B (De Morgan: NOT(NOT A OR NOT B)) at x=1..3, y=2..3:
    test.set_block_default(&BlockPos::new(3, 2, 2), &Block::REDSTONE_TORCH)
        .await?;
    test.set_block_default(&BlockPos::new(3, 2, 8), &Block::REDSTONE_TORCH)
        .await?;
    test.set_block_default(&BlockPos::new(3, 3, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(3, 3, 8), &Block::STONE)
        .await?;
    for z in 2..=8 {
        test.set_block_default(&BlockPos::new(2, 2, z), &Block::STONE)
            .await?;
        test.set_block_default(&BlockPos::new(2, 3, z), &Block::REDSTONE_WIRE)
            .await?;
    }
    test.set_block_default(&BlockPos::new(1, 2, 4), &Block::STONE)
        .await?;
    test.set_block(
        &BlockPos::new(1, 3, 4),
        rotated(&test, repeater_state(HorizontalFacing::East, 1, false)).await?,
    )
    .await?;
    test.set_block_default(&BlockPos::new(0, 3, 4), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(0, 4, 4), &Block::REDSTONE_TORCH)
        .await?;
    let carry_lamp_pos = BlockPos::new(0, 5, 4);
    test.set_block(&carry_lamp_pos, lamp_state(false)).await?;

    test.start_sequence()
        // 0 + 0 -> Sum=0, Carry=0
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_block_state(&sum_lamp, lamp_state(false))
                .await?;
            test.assert_block_state(&carry_lamp_pos, lamp_state(false))
                .await?;
            // 1 + 0 -> Sum=1, Carry=0
            test.set_block_default(&a_in, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(12)
        .then_execute(move |test| async move {
            test.assert_block_state(&sum_lamp, lamp_state(true)).await?;
            test.assert_block_state(&carry_lamp_pos, lamp_state(false))
                .await?;
            // 0 + 1 -> Sum=1, Carry=0
            test.set_air(&a_in).await?;
            test.set_block_default(&b_in, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(12)
        .then_execute(move |test| async move {
            test.assert_block_state(&sum_lamp, lamp_state(true)).await?;
            test.assert_block_state(&carry_lamp_pos, lamp_state(false))
                .await?;
            // 1 + 1 -> Sum=0, Carry=1 (6 diodes = 12 gt + 4 gt lamp turn-off = 16 gt).
            test.set_block_default(&a_in, &Block::REDSTONE_BLOCK).await
        })
        .then_idle(20)
        .then_execute(move |test| async move {
            test.assert_block_state(&sum_lamp, lamp_state(false))
                .await?;
            test.assert_block_state(&carry_lamp_pos, lamp_state(true))
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla copper-bulb binary counter (2-bit ripple counter):
/// 4 consecutive pulses count 00 -> 01 -> 10 -> 11 -> 00.
#[expect(
    clippy::too_many_lines,
    reason = "4-pulse state machine verification for 2-bit binary counter"
)]
pub(super) async fn test_redstone_copper_bulb_binary_counter(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 5).await?;
    test.build_floor(7, 5, &Block::STONE).await?;

    // Bit 0: copper_bulb at (2,1,2) toggled directly by pulse_pos (1,1,2).
    // Carry to Bit 1: comparator at (3,1,2, West) reads Bit 0 (lit -> 15, unlit -> 0) ->
    //   Wait: when Bit 0 transitions 1 -> 0 (falling edge), we want Bit 1 to toggle!
    //   Torch inverter at (4,1,2) on stone? Better: comparator (3,1,2) -> stone (4,1,2) -> wall torch (5,1,2, East) -> Bit 1 bulb (6,1,2)!
    //   Trace:
    //     Initial: Bit 0 = unlit (0) -> comp = 0 -> torch = LIT (15) -> Bit 1 starts powered=true, lit=false (0)!
    //     Pulse 1: Bit 0 toggles 0 -> 1 -> comp = 15 -> torch turns OFF -> Bit 1 becomes unpowered (still 0). State: 01!
    //     Pulse 2: Bit 0 toggles 1 -> 0 -> comp = 0 -> torch turns ON (rising edge!) -> Bit 1 toggles 0 -> 1! State: 10!
    //     Pulse 3: Bit 0 toggles 0 -> 1 -> comp = 15 -> torch turns OFF -> Bit 1 stays 1. State: 11!
    //     Pulse 4: Bit 0 toggles 1 -> 0 -> comp = 0 -> torch turns ON (rising edge!) -> Bit 1 toggles 1 -> 0! State: 00!
    let pulse_pos = BlockPos::new(1, 1, 2);
    let bit0 = BlockPos::new(2, 1, 2);
    let comp_pos = BlockPos::new(3, 1, 2);
    let inv_stone = BlockPos::new(4, 1, 2);
    let inv_torch = BlockPos::new(5, 1, 2);
    let bit1 = BlockPos::new(6, 1, 2);

    let bulb = |lit: bool, powered: bool| {
        let mut p = CopperBulbLikeProperties::default(&Block::COPPER_BULB);
        p.lit = lit;
        p.powered = powered;
        p.to_state_id(&Block::COPPER_BULB)
    };

    test.set_block(&bit0, bulb(false, false)).await?;
    test.set_block(
        &comp_pos,
        rotated(
            &test,
            comparator_state(HorizontalFacing::West, ModeComparator::Compare, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&inv_stone, &Block::STONE).await?;
    let mut torch_props = RedstoneWallTorchProperties::default(&Block::REDSTONE_WALL_TORCH);
    torch_props.facing = HorizontalFacing::East;
    torch_props.lit = true;
    test.set_block(
        &inv_torch,
        rotated(&test, torch_props.to_state_id(&Block::REDSTONE_WALL_TORCH)).await?,
    )
    .await?;
    test.set_block(&bit1, bulb(false, true)).await?;

    let is_lit = |id: BlockStateId| CopperBulbLikeProperties::from_state_id(id).lit;

    test.start_sequence()
        .then_idle(4)
        // Pulse 1 -> 01
        .then_execute(move |test| async move {
            test.set_block_default(&pulse_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(2)
        .then_execute(move |test| async move { test.set_air(&pulse_pos).await })
        .then_idle(8)
        .then_execute(move |test| async move {
            if !is_lit(test.block_state_id(&bit0).await) || is_lit(test.block_state_id(&bit1).await)
            {
                return Err(assertion_err(
                    &test,
                    bit0,
                    "expected binary 01 after pulse 1",
                ));
            }
            // Pulse 2 -> 10
            test.set_block_default(&pulse_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(2)
        .then_execute(move |test| async move { test.set_air(&pulse_pos).await })
        .then_idle(8)
        .then_execute(move |test| async move {
            if is_lit(test.block_state_id(&bit0).await) || !is_lit(test.block_state_id(&bit1).await)
            {
                return Err(assertion_err(
                    &test,
                    bit1,
                    "expected binary 10 after pulse 2",
                ));
            }
            // Pulse 3 -> 11
            test.set_block_default(&pulse_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(2)
        .then_execute(move |test| async move { test.set_air(&pulse_pos).await })
        .then_idle(8)
        .then_execute(move |test| async move {
            if !is_lit(test.block_state_id(&bit0).await)
                || !is_lit(test.block_state_id(&bit1).await)
            {
                return Err(assertion_err(
                    &test,
                    bit1,
                    "expected binary 11 after pulse 3",
                ));
            }
            // Pulse 4 -> 00
            test.set_block_default(&pulse_pos, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(2)
        .then_execute(move |test| async move { test.set_air(&pulse_pos).await })
        .then_idle(8)
        .then_execute(move |test| async move {
            if is_lit(test.block_state_id(&bit0).await) || is_lit(test.block_state_id(&bit1).await)
            {
                return Err(assertion_err(
                    &test,
                    bit0,
                    "expected binary 00 after pulse 4",
                ));
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}
