use pumpkin_data::{
    Block, BlockStateId, HorizontalFacingExt,
    block_properties::{
        AcaciaShelfLikeProperties, AttachFace, CalibratedSculkSensorLikeProperties,
        ComparatorLikeProperties, CopperBulbLikeProperties, DispenserLikeProperties, EastRedstone,
        Facing, HorizontalFacing, LeverLikeProperties, ModeComparator, NorthRedstone,
        ObserverLikeProperties, RedstoneOreLikeProperties, RedstoneWallTorchProperties,
        RedstoneWireLikeProperties, RepeaterLikeProperties, SculkSensorLikeProperties,
        SculkSensorPhase, SideChainPart, SlabType, SouthRedstone, StickyPistonLikeProperties,
        StoneSlabProperties, WestRedstone,
    },
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_inventory::Inventory;
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::block::entities::BlockEntity;
use crate::server::server_test_manager::server_world;

pub(super) async fn rotated(
    test: &GameTestContext,
    state_id: BlockStateId,
) -> GameTestResult<BlockStateId> {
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

async fn assert_calibrated_phase(
    test: &GameTestContext,
    pos: &BlockPos,
    expected: SculkSensorPhase,
    context: &str,
) -> GameTestResult<()> {
    let actual = CalibratedSculkSensorLikeProperties::from_state_id(test.block_state_id(pos).await)
        .sculk_sensor_phase;
    if actual != expected {
        return Err(assertion_err(
            test,
            *pos,
            format!("{context}: expected {expected:?}, got {actual:?}"),
        ));
    }
    Ok(())
}

fn wire_power(state_id: BlockStateId) -> u8 {
    RedstoneWireLikeProperties::from_state_id(state_id).power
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

fn observer_state(facing: Facing, powered: bool) -> BlockStateId {
    let mut props = ObserverLikeProperties::default(&Block::OBSERVER);
    props.facing = facing;
    props.powered = powered;
    props.to_state_id(&Block::OBSERVER)
}

fn copper_bulb_state(lit: bool, powered: bool) -> BlockStateId {
    let mut props = CopperBulbLikeProperties::default(&Block::COPPER_BULB);
    props.lit = lit;
    props.powered = powered;
    props.to_state_id(&Block::COPPER_BULB)
}

/// Vanilla quasi-connectivity (QC) and BUD behaviour for pistons:
/// powering `pos.up()` from two blocks above does not extend the piston until
/// it receives a block update; removing that power leaves it extended until updated.
pub(super) async fn test_redstone_qc_piston_bud_extend_and_retract(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 5, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let piston_pos = BlockPos::new(2, 1, 2);
    let front_pos = BlockPos::new(3, 1, 2);
    let pushed_pos = BlockPos::new(4, 1, 2);
    let qc_power_pos = BlockPos::new(2, 3, 2);
    let update_pos = BlockPos::new(2, 1, 3);

    test.set_block(
        &piston_pos,
        rotated(&test, piston_state(&Block::PISTON, Facing::East, false)).await?,
    )
    .await?;
    test.set_block_default(&front_pos, &Block::GOLD_BLOCK)
        .await?;

    // Place power 2 blocks above the piston: powers pos.up() without notifying piston_pos.
    test.set_block_default(&qc_power_pos, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| async move {
            // BUD state: still unextended before a direct neighbor update.
            test.assert_block_present(&front_pos, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&pushed_pos, &Block::AIR).await?;
            // Send a neighbor update directly to the piston.
            test.set_block_default(&update_pos, &Block::STONE).await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_pos, &Block::PISTON_HEAD)
                .await?;
            test.assert_block_present(&pushed_pos, &Block::GOLD_BLOCK)
                .await?;
            // Remove QC power without directly updating the piston.
            test.set_air(&qc_power_pos).await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            // BUD-unpowered: stays extended until updated.
            test.assert_block_present(&front_pos, &Block::PISTON_HEAD)
                .await?;
            test.set_air(&update_pos).await
        })
        .then_idle(4)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_pos, &Block::AIR).await?;
            test.assert_block_present(&pushed_pos, &Block::GOLD_BLOCK)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla quasi-connectivity (QC) and BUD behaviour for droppers and dispensers:
/// powering `pos.up()` from two blocks above does not trigger them until they receive
/// a direct neighbor update.
pub(super) async fn test_redstone_qc_dropper_and_dispenser_bud(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 5, 6).await?;
    test.build_floor(6, 6, &Block::STONE).await?;

    let dropper_pos = BlockPos::new(2, 1, 1);
    let chest_pos = BlockPos::new(3, 1, 1);
    let dropper_qc_power = BlockPos::new(2, 3, 1);
    let dropper_update = BlockPos::new(1, 1, 1);

    let dispenser_pos = BlockPos::new(2, 1, 4);
    let water_target = BlockPos::new(3, 1, 4);
    let dispenser_qc_power = BlockPos::new(2, 3, 4);
    let dispenser_update = BlockPos::new(1, 1, 4);

    let mut dropper_props = DispenserLikeProperties::default(&Block::DROPPER);
    dropper_props.facing = Facing::East;
    test.set_block(
        &dropper_pos,
        rotated(&test, dropper_props.to_state_id(&Block::DROPPER)).await?,
    )
    .await?;
    test.set_block_default(&chest_pos, &Block::CHEST).await?;
    test.set_container_item(&dropper_pos, 0, "minecraft:emerald", 1)
        .await?;

    let mut dispenser_props = DispenserLikeProperties::default(&Block::DISPENSER);
    dispenser_props.facing = Facing::East;
    test.set_block(
        &dispenser_pos,
        rotated(&test, dispenser_props.to_state_id(&Block::DISPENSER)).await?,
    )
    .await?;
    for wall in [
        BlockPos::new(4, 1, 4),
        BlockPos::new(3, 1, 3),
        BlockPos::new(3, 1, 5),
    ] {
        test.set_block_default(&wall, &Block::STONE).await?;
    }
    test.set_container_item(&dispenser_pos, 0, "minecraft:water_bucket", 1)
        .await?;

    // Power 2 blocks above each block: QC-powered without a direct update.
    test.set_block_default(&dropper_qc_power, &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block_default(&dispenser_qc_power, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_container_empty(&chest_pos).await?;
            test.assert_block_present(&water_target, &Block::AIR)
                .await?;
            // Send direct neighbor updates.
            test.set_block_default(&dropper_update, &Block::STONE)
                .await?;
            test.set_block_default(&dispenser_update, &Block::STONE)
                .await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&chest_pos, "minecraft:emerald", 1)
                .await?;
            test.assert_block_present(&water_target, &Block::WATER)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla transparent-block one-way vertical dust diodes:
/// redstone dust travels up onto glowstone and top slabs, does not travel down off them,
/// and solid blocks above dust cut vertical connections while glass does not.
pub(super) async fn test_redstone_transparent_block_one_way_dust_diode(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 10).await?;
    test.build_floor(7, 10, &Block::STONE).await?;

    // Lane 1 (z=1): glowstone allows dust UP.
    let up_src = BlockPos::new(1, 1, 1);
    let up_low = BlockPos::new(2, 1, 1);
    let up_glow = BlockPos::new(3, 1, 1);
    let up_high = BlockPos::new(3, 2, 1);
    test.set_block_default(&up_glow, &Block::GLOWSTONE).await?;
    test.set_block_default(&up_low, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&up_high, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&up_src, &Block::REDSTONE_BLOCK)
        .await?;

    // Lane 2 (z=3): glowstone blocks dust DOWN.
    let down_src = BlockPos::new(1, 2, 3);
    let down_support = BlockPos::new(1, 1, 3);
    let down_glow = BlockPos::new(2, 1, 3);
    let down_high = BlockPos::new(2, 2, 3);
    let down_low = BlockPos::new(3, 1, 3);
    test.set_block_default(&down_support, &Block::STONE).await?;
    test.set_block_default(&down_glow, &Block::GLOWSTONE)
        .await?;
    test.set_block_default(&down_high, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&down_low, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&down_src, &Block::REDSTONE_BLOCK)
        .await?;

    // Lane 3 (z=5): top stone slab allows dust UP, blocks dust DOWN.
    let mut top_slab_props = StoneSlabProperties::default(&Block::STONE_SLAB);
    top_slab_props.r#type = SlabType::Top;
    let top_slab = top_slab_props.to_state_id(&Block::STONE_SLAB);

    let slab_src = BlockPos::new(1, 2, 5);
    let slab_support = BlockPos::new(1, 1, 5);
    let slab_pos = BlockPos::new(2, 1, 5);
    let slab_high = BlockPos::new(2, 2, 5);
    let slab_low = BlockPos::new(3, 1, 5);
    test.set_block_default(&slab_support, &Block::STONE).await?;
    test.set_block(&slab_pos, top_slab).await?;
    test.set_block_default(&slab_high, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&slab_low, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&slab_src, &Block::REDSTONE_BLOCK)
        .await?;

    // Lane 4 (z=7): solid block above lower dust cuts step-up; glass does not.
    let cut_src = BlockPos::new(1, 1, 7);
    let cut_low = BlockPos::new(2, 1, 7);
    let cut_cap = BlockPos::new(2, 2, 7);
    let cut_step = BlockPos::new(3, 1, 7);
    let cut_high = BlockPos::new(3, 2, 7);
    test.set_block_default(&cut_step, &Block::STONE).await?;
    test.set_block_default(&cut_low, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&cut_high, &Block::REDSTONE_WIRE)
        .await?;
    test.set_block_default(&cut_cap, &Block::STONE).await?;
    test.set_block_default(&cut_src, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &up_high, 14, "dust on glowstone").await?;
            assert_wire_power(&test, &down_low, 0, "glowstone downward block").await?;
            assert_wire_power(&test, &slab_low, 0, "top slab downward block").await?;
            assert_wire_power(&test, &cut_high, 0, "solid block cuts step-up").await?;
            // Replace solid cap with glass: glass must NOT cut the vertical connection.
            test.set_block_default(&cut_cap, &Block::GLASS).await
        })
        .then_idle(2)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &cut_high, 14, "glass allows step-up").await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla redstone conductivity:
/// repeaters strongly power conductive blocks (stone), but non-conductors (glass, glowstone,
/// ice, sea lantern) do not transmit strong power to adjacent dust.
pub(super) async fn test_redstone_non_conductor_blocks_do_not_transmit_power(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 11).await?;
    test.build_floor(7, 11, &Block::STONE).await?;

    let lanes: [(i32, &Block, u8); 5] = [
        (1, &Block::STONE, 15),
        (3, &Block::GLASS, 0),
        (5, &Block::GLOWSTONE, 0),
        (7, &Block::ICE, 0),
        (9, &Block::SEA_LANTERN, 0),
    ];

    for &(z, block, _) in &lanes {
        test.set_block(
            &BlockPos::new(2, 1, z),
            rotated(&test, repeater_state(HorizontalFacing::West, 1, false)).await?,
        )
        .await?;
        test.set_block_default(&BlockPos::new(3, 1, z), block)
            .await?;
        test.set_block_default(&BlockPos::new(4, 1, z), &Block::REDSTONE_WIRE)
            .await?;
        test.set_block_default(&BlockPos::new(1, 1, z), &Block::REDSTONE_BLOCK)
            .await?;
    }

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| async move {
            for &(z, block, expected) in &lanes {
                let pos = BlockPos::new(4, 1, z);
                let actual = wire_power(test.block_state_id(&pos).await);
                if actual != expected {
                    return Err(assertion_err(
                        &test,
                        pos,
                        format!(
                            "block {} at z={z}: expected output dust power {expected}, got {actual}",
                            block.name
                        ),
                    ));
                }
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

/// Vanilla redstone dust dot vs. cross toggle:
/// right-clicking isolated dust toggles between cross (powers adjacent blocks) and dot
/// (does not power adjacent blocks).
pub(super) async fn test_redstone_dust_dot_and_cross_toggle(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 6, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let torch_pos = BlockPos::new(2, 1, 2);
    let support_pos = BlockPos::new(2, 2, 2);
    let dust_pos = BlockPos::new(2, 3, 2);
    let lamp_pos = BlockPos::new(3, 3, 2);
    let stand_pos = BlockPos::new(2, 2, 1);

    test.set_block_default(&torch_pos, &Block::REDSTONE_TORCH)
        .await?;
    test.set_block_default(&support_pos, &Block::STONE).await?;
    test.set_block_default(&stand_pos, &Block::STONE).await?;
    test.set_block_default(&lamp_pos, &Block::REDSTONE_LAMP)
        .await?;

    let mut cross = RedstoneWireLikeProperties::default(&Block::REDSTONE_WIRE);
    cross.north = NorthRedstone::Side;
    cross.south = SouthRedstone::Side;
    cross.east = EastRedstone::Side;
    cross.west = WestRedstone::Side;
    test.set_block(&dust_pos, cross.to_state_id(&Block::REDSTONE_WIRE))
        .await?;

    let player = test
        .spawn_simulated_player(
            "DustTester",
            Vector3::new(2.5, 3.0, 1.5),
            GameMode::Creative,
        )
        .await?;
    let player_toggle_back = player.clone();

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| {
            let player = player.clone();
            async move {
                test.assert_block_state(&lamp_pos, lamp_state(true)).await?;
                // Toggle cross -> dot.
                player.use_block(&test.absolute_pos(&dust_pos), Hand::Right)
            }
        })
        .then_idle(6)
        .then_execute(move |test| {
            let player = player_toggle_back.clone();
            async move {
                test.assert_block_state(&lamp_pos, lamp_state(false))
                    .await?;
                // Toggle dot -> cross.
                player.use_block(&test.absolute_pos(&dust_pos), Hand::Right)
            }
        })
        .then_idle(2)
        .then_execute(move |test| async move {
            test.assert_block_state(&lamp_pos, lamp_state(true)).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla sticky piston 1-redstone-tick (2-gt) pulse block spitting:
/// an observer pulse makes a sticky piston leave its block behind on the first pulse
/// and pull it back on the second pulse.
pub(super) async fn test_redstone_sticky_piston_1_tick_pulse_spits_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let trigger_pos = BlockPos::new(0, 1, 2);
    let observer_pos = BlockPos::new(1, 1, 2);
    let piston_pos = BlockPos::new(2, 1, 2);
    let front_pos = BlockPos::new(3, 1, 2);
    let spat_pos = BlockPos::new(4, 1, 2);

    test.set_block(
        &observer_pos,
        rotated(&test, observer_state(Facing::West, false)).await?,
    )
    .await?;
    test.set_block(
        &piston_pos,
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::East, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&front_pos, &Block::GOLD_BLOCK)
        .await?;

    // Trigger first 2-gt pulse.
    test.set_block_default(&trigger_pos, &Block::STONE).await?;

    test.start_sequence()
        .then_idle(12)
        .then_execute(move |test| async move {
            // Block should be spat out and piston retracted.
            test.assert_block_present(&front_pos, &Block::AIR).await?;
            test.assert_block_present(&spat_pos, &Block::GOLD_BLOCK)
                .await?;
            // Trigger second 2-gt pulse.
            test.set_air(&trigger_pos).await
        })
        .then_idle(12)
        .then_execute(move |test| async move {
            // Block should be pulled back.
            test.assert_block_present(&front_pos, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&spat_pos, &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla piston 12-block push limit:
/// a piston pushes a row of 12 blocks, but refuses to extend against 13 blocks.
pub(super) async fn test_redstone_piston_12_block_push_limit(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(17, 4, 5).await?;
    test.build_floor(17, 5, &Block::STONE).await?;

    // Lane z=1: 12 blocks (should push).
    let piston_12 = BlockPos::new(1, 1, 1);
    test.set_block(
        &piston_12,
        rotated(&test, piston_state(&Block::PISTON, Facing::East, false)).await?,
    )
    .await?;
    for x in 2..=13 {
        test.set_block_default(&BlockPos::new(x, 1, 1), &Block::GOLD_BLOCK)
            .await?;
    }

    // Lane z=3: 13 blocks (must not push).
    let piston_13 = BlockPos::new(1, 1, 3);
    test.set_block(
        &piston_13,
        rotated(&test, piston_state(&Block::PISTON, Facing::East, false)).await?,
    )
    .await?;
    for x in 2..=14 {
        test.set_block_default(&BlockPos::new(x, 1, 3), &Block::DIAMOND_BLOCK)
            .await?;
    }

    test.set_block_default(&BlockPos::new(1, 2, 1), &Block::REDSTONE_BLOCK)
        .await?;
    test.set_block_default(&BlockPos::new(1, 2, 3), &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&BlockPos::new(2, 1, 1), &Block::PISTON_HEAD)
                .await?;
            test.assert_block_present(&BlockPos::new(14, 1, 1), &Block::GOLD_BLOCK)
                .await?;

            test.assert_block_present(&BlockPos::new(2, 1, 3), &Block::DIAMOND_BLOCK)
                .await?;
            test.assert_block_present(&BlockPos::new(15, 1, 3), &Block::AIR)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla slime/honey separation:
/// a slime block pushed and pulled by a sticky piston drags adjacent normal blocks
/// but does not stick to an adjacent honey block.
pub(super) async fn test_redstone_piston_slime_and_honey_separation(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 5, 6).await?;
    test.build_floor(6, 6, &Block::STONE).await?;

    // Elevated at y=2 so the slime block does not stick to the stone floor at y=0.
    let piston_pos = BlockPos::new(1, 2, 2);
    let power_pos = BlockPos::new(1, 3, 2);
    let slime_pos = BlockPos::new(2, 2, 2);
    let gold_pos = BlockPos::new(2, 2, 1);
    let honey_pos = BlockPos::new(2, 2, 3);

    test.set_block(
        &piston_pos,
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::East, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&slime_pos, &Block::SLIME_BLOCK)
        .await?;
    test.set_block_default(&gold_pos, &Block::GOLD_BLOCK)
        .await?;
    test.set_block_default(&honey_pos, &Block::HONEY_BLOCK)
        .await?;
    test.set_block_default(&power_pos, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            // Slime and gold moved east; honey stayed put.
            test.assert_block_present(&BlockPos::new(3, 2, 2), &Block::SLIME_BLOCK)
                .await?;
            test.assert_block_present(&BlockPos::new(3, 2, 1), &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&honey_pos, &Block::HONEY_BLOCK)
                .await?;
            test.assert_block_present(&BlockPos::new(3, 2, 3), &Block::AIR)
                .await?;

            test.set_air(&power_pos).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            // Slime and gold pulled back; honey still unmoved.
            test.assert_block_present(&slime_pos, &Block::SLIME_BLOCK)
                .await?;
            test.assert_block_present(&gold_pos, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&honey_pos, &Block::HONEY_BLOCK)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `PushOnly` behaviour for glazed terracotta:
/// a sticky piston pushes glazed terracotta forward, but does not pull it back on retraction.
pub(super) async fn test_redstone_piston_glazed_terracotta_push_only(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let piston_pos = BlockPos::new(1, 1, 2);
    let power_pos = BlockPos::new(1, 2, 2);
    let front_pos = BlockPos::new(2, 1, 2);
    let pushed_pos = BlockPos::new(3, 1, 2);

    test.set_block(
        &piston_pos,
        rotated(
            &test,
            piston_state(&Block::STICKY_PISTON, Facing::East, false),
        )
        .await?,
    )
    .await?;
    test.set_block_default(&front_pos, &Block::WHITE_GLAZED_TERRACOTTA)
        .await?;
    test.set_block_default(&power_pos, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_pos, &Block::PISTON_HEAD)
                .await?;
            test.assert_block_present(&pushed_pos, &Block::WHITE_GLAZED_TERRACOTTA)
                .await?;
            test.set_air(&power_pos).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_pos, &Block::AIR).await?;
            test.assert_block_present(&pushed_pos, &Block::WHITE_GLAZED_TERRACOTTA)
                .await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla horizontal double piston extender:
/// extends a block two spaces forward and retracts it back to its starting position.
pub(super) async fn test_redstone_double_piston_extender(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 5).await?;
    test.build_floor(7, 5, &Block::STONE).await?;

    let rear_piston = BlockPos::new(1, 1, 2);
    let front_piston_retracted = BlockPos::new(2, 1, 2);
    let front_piston_extended = BlockPos::new(3, 1, 2);
    let block_pos_start = BlockPos::new(3, 1, 2);
    let block_pos_mid = BlockPos::new(4, 1, 2);
    let block_pos_end = BlockPos::new(5, 1, 2);

    let rear_power = BlockPos::new(1, 2, 2);
    let front_power_ext = BlockPos::new(3, 2, 2);
    let front_power_ret = BlockPos::new(2, 2, 2);

    let sticky_east = rotated(
        &test,
        piston_state(&Block::STICKY_PISTON, Facing::East, false),
    )
    .await?;
    test.set_block(&rear_piston, sticky_east).await?;
    test.set_block(&front_piston_retracted, sticky_east).await?;
    test.set_block_default(&block_pos_start, &Block::GOLD_BLOCK)
        .await?;

    // Step 1: extend rear piston.
    test.set_block_default(&rear_power, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_piston_extended, &Block::STICKY_PISTON)
                .await?;
            test.assert_block_present(&block_pos_mid, &Block::GOLD_BLOCK)
                .await?;
            // Step 2: extend front piston.
            test.set_block_default(&front_power_ext, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_block_present(&block_pos_end, &Block::GOLD_BLOCK)
                .await?;
            // Step 3: retract front piston.
            test.set_air(&front_power_ext).await
        })
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_block_present(&block_pos_mid, &Block::GOLD_BLOCK)
                .await?;
            // Step 4: retract rear piston (pulls front piston back, leaves block at mid).
            test.set_air(&rear_power).await
        })
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_block_present(&front_piston_retracted, &Block::STICKY_PISTON)
                .await?;
            test.assert_block_present(&block_pos_mid, &Block::GOLD_BLOCK)
                .await?;
            // Step 5: extend front piston to grab block at mid.
            test.set_block_default(&front_power_ret, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(5)
        .then_execute(move |test| async move { test.set_air(&front_power_ret).await })
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_block_present(&block_pos_start, &Block::GOLD_BLOCK)
                .await?;
            test.assert_block_present(&block_pos_mid, &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla redstone torch burnout:
/// a self-oscillating 1-clock wall torch burns out after 8 toggles in 60 ticks and
/// stays off until the 160-tick cooldown elapses.
pub(super) async fn test_redstone_torch_burnout(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(6, 5, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let support_pos = BlockPos::new(2, 2, 2);
    let dust_pos = BlockPos::new(2, 3, 2);
    let torch_pos = BlockPos::new(3, 2, 2);
    let cap_pos = BlockPos::new(3, 3, 2);

    test.set_block_default(&support_pos, &Block::STONE).await?;
    test.set_block_default(&cap_pos, &Block::STONE).await?;
    test.set_block_default(&dust_pos, &Block::REDSTONE_WIRE)
        .await?;

    let mut torch_props = RedstoneWallTorchProperties::default(&Block::REDSTONE_WALL_TORCH);
    torch_props.facing = HorizontalFacing::East;
    torch_props.lit = true;
    let unlit_torch = {
        let mut off = torch_props;
        off.lit = false;
        rotated(&test, off.to_state_id(&Block::REDSTONE_WALL_TORCH)).await?
    };
    test.set_block(
        &torch_pos,
        rotated(&test, torch_props.to_state_id(&Block::REDSTONE_WALL_TORCH)).await?,
    )
    .await?;

    // After ~40 ticks, the 1-clock must have burned out and remain unlit across consecutive ticks.
    test.start_sequence()
        .then_idle(45)
        .then_execute_for(12, move |test| async move {
            test.assert_block_state(&torch_pos, unlit_torch).await
        })
        .then_succeed();
    Ok(())
}

/// Vanilla comparator reading containers through a solid block:
/// a comparator reads a chest's fill level through an intervening stone block, and
/// a direct power source into that solid block overrides the container signal.
pub(super) async fn test_redstone_comparator_reads_through_solid_block(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;

    let chest_pos = BlockPos::new(1, 1, 2);
    let solid_pos = BlockPos::new(2, 1, 2);
    let comp_pos = BlockPos::new(3, 1, 2);
    let out_dust = BlockPos::new(4, 1, 2);
    let repeater_pos = BlockPos::new(2, 1, 3);
    let direct_power = BlockPos::new(2, 1, 4);

    test.set_block_default(&chest_pos, &Block::CHEST).await?;
    test.set_container_item(&chest_pos, 0, "minecraft:stone", 64)
        .await?;
    test.set_block_default(&solid_pos, &Block::STONE).await?;

    let mut comp_props = ComparatorLikeProperties::default(&Block::COMPARATOR);
    comp_props.facing = HorizontalFacing::West;
    comp_props.mode = ModeComparator::Compare;
    comp_props.powered = false;
    test.set_block(
        &comp_pos,
        rotated(&test, comp_props.to_state_id(&Block::COMPARATOR)).await?,
    )
    .await?;
    test.set_block_default(&out_dust, &Block::REDSTONE_WIRE)
        .await?;
    // Unpowered repeater pointing North into solid_pos; will strongly power solid_pos when driven.
    test.set_block(
        &repeater_pos,
        rotated(&test, repeater_state(HorizontalFacing::South, 1, false)).await?,
    )
    .await?;

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| async move {
            let power = wire_power(test.block_state_id(&out_dust).await);
            if power != 1 {
                return Err(assertion_err(
                    &test,
                    out_dust,
                    format!(
                        "expected comparator through stone to output 1 for 1 stack in chest, got {power}"
                    ),
                ));
            }
            // Strongly power the solid block via repeater: direct signal 15 overrides container signal.
            test.set_block_default(&direct_power, &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            let power = wire_power(test.block_state_id(&out_dust).await);
            if power != 15 {
                return Err(assertion_err(
                    &test,
                    out_dust,
                    format!(
                        "expected directly powered solid block to output 15, got {power}"
                    ),
                ));
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

/// Vanilla observer moved by a piston:
/// when a piston pushes an observer into a new position, the observer emits a 2-tick pulse
/// after arriving, toggling a copper bulb behind it.
pub(super) async fn test_redstone_observer_pulses_when_moved_by_piston(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 6).await?;
    test.build_floor(6, 6, &Block::STONE).await?;

    let piston_pos = BlockPos::new(1, 1, 2);
    let power_pos = BlockPos::new(1, 2, 2);
    let observer_start = BlockPos::new(2, 1, 2);
    let observer_end = BlockPos::new(3, 1, 2);
    let bulb_pos = BlockPos::new(3, 1, 3);

    test.set_block(
        &piston_pos,
        rotated(&test, piston_state(&Block::PISTON, Facing::East, false)).await?,
    )
    .await?;
    // Observer facing North outputs South into bulb_pos once pushed to observer_end.
    test.set_block(
        &observer_start,
        rotated(&test, observer_state(Facing::North, false)).await?,
    )
    .await?;
    test.set_block(&bulb_pos, copper_bulb_state(false, false))
        .await?;

    test.set_block_default(&power_pos, &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_block_present(&observer_end, &Block::OBSERVER)
                .await?;
            test.assert_block_state(&bulb_pos, copper_bulb_state(true, false))
                .await
        })
        .then_succeed();
    Ok(())
}

// Sensor delivery requires the surrounding 3×3 chunks, beyond these small structures.
async fn sensor_neighbors_ticking(test: &GameTestContext, sensor: BlockPos) -> GameTestResult<()> {
    let center = test.absolute_pos(&sensor);
    let ready = test
        .world()
        .test_area_loaded_and_ticking(&center.add(-16, 0, -16), &center.add(17, 1, 17))
        .await;
    test.assert_true(ready, "Waiting for the sensor's neighboring chunks")
}

/// Vanilla sculk sensor activation, wool occlusion, and 30-tick active duration.
pub(super) async fn test_redstone_sculk_sensor_vibration_and_wool_occlusion(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 9).await?;
    test.build_floor(7, 9, &Block::STONE).await?;

    let open_sensor = BlockPos::new(3, 1, 1);
    let open_lamp = BlockPos::new(4, 1, 1);
    let lever_support = BlockPos::new(3, 1, 4);
    let lever_pos = BlockPos::new(3, 2, 4);
    let occluded_sensor = BlockPos::new(3, 1, 7);
    let occluded_lamp = BlockPos::new(4, 1, 7);

    test.set_block_default(&open_sensor, &Block::SCULK_SENSOR)
        .await?;
    test.set_block(&open_lamp, lamp_state(false)).await?;
    test.set_block_default(&occluded_sensor, &Block::SCULK_SENSOR)
        .await?;
    test.set_block(&occluded_lamp, lamp_state(false)).await?;

    // Wool wall between lever_pos (z=4) and occluded_sensor (z=7).
    for x in 1..=5 {
        for y in 1..=3 {
            test.set_block_default(&BlockPos::new(x, y, 6), &Block::WHITE_WOOL)
                .await?;
        }
    }

    test.set_block_default(&lever_support, &Block::STONE)
        .await?;
    let mut lever_props = LeverLikeProperties::default(&Block::LEVER);
    lever_props.face = AttachFace::Floor;
    lever_props.facing = HorizontalFacing::North;
    lever_props.powered = false;
    test.set_block(
        &lever_pos,
        rotated(&test, lever_props.to_state_id(&Block::LEVER)).await?,
    )
    .await?;

    test.start_sequence()
        .then_wait_until(move |test| async move {
            sensor_neighbors_ticking(&test, open_sensor).await?;
            sensor_neighbors_ticking(&test, occluded_sensor).await
        })
        .then_idle(2)
        .then_execute(move |test| async move { test.pull_lever(&lever_pos).await })
        .then_idle(10)
        .then_execute(move |test| async move {
            let open_props =
                SculkSensorLikeProperties::from_state_id(test.block_state_id(&open_sensor).await);
            if open_props.sculk_sensor_phase != SculkSensorPhase::Active {
                return Err(assertion_err(
                    &test,
                    open_sensor,
                    format!(
                        "expected open sculk sensor to be active, got {:?}",
                        open_props.sculk_sensor_phase
                    ),
                ));
            }
            test.assert_block_state(&open_lamp, lamp_state(true))
                .await?;

            let occ_props = SculkSensorLikeProperties::from_state_id(
                test.block_state_id(&occluded_sensor).await,
            );
            if occ_props.sculk_sensor_phase != SculkSensorPhase::Inactive {
                return Err(assertion_err(
                    &test,
                    occluded_sensor,
                    format!(
                        "expected wool-occluded sculk sensor to stay inactive, got {:?}",
                        occ_props.sculk_sensor_phase
                    ),
                ));
            }
            test.assert_block_state(&occluded_lamp, lamp_state(false))
                .await
        })
        .then_idle(45)
        .then_execute(move |test| async move {
            let open_props =
                SculkSensorLikeProperties::from_state_id(test.block_state_id(&open_sensor).await);
            if open_props.sculk_sensor_phase != SculkSensorPhase::Inactive {
                return Err(assertion_err(
                    &test,
                    open_sensor,
                    format!(
                        "expected sculk sensor to return to inactive after active + cooldown, got {:?}",
                        open_props.sculk_sensor_phase
                    ),
                ));
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

/// Vanilla calibrated sculk sensor frequency filtering and 10-tick active window:
/// calibrated to frequency 10 (`block_activate`), it ignores `block_place` (13) and
/// activates on lever pull (10), then deactivates after 10 active + 10 cooldown ticks.
pub(super) async fn test_redstone_calibrated_sculk_sensor_frequency_filter(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(10, 4, 7).await?;
    test.build_floor(10, 7, &Block::STONE).await?;

    // Feed signal strength 10 into the West calibration face of a sensor facing East:
    // redstone block at x=1 -> dust at x=2 (15), 3 (14), 4 (13), 5 (12), 6 (11), 7 (10) -> sensor at x=8.
    let sensor_pos = BlockPos::new(8, 1, 3);
    let lamp_pos = BlockPos::new(8, 1, 2);
    let place_pos = BlockPos::new(8, 1, 5);
    let lever_support = BlockPos::new(7, 1, 5);
    let lever_pos = BlockPos::new(7, 2, 5);

    let mut cal_props =
        CalibratedSculkSensorLikeProperties::default(&Block::CALIBRATED_SCULK_SENSOR);
    cal_props.facing = HorizontalFacing::East;
    test.set_block(
        &sensor_pos,
        rotated(
            &test,
            cal_props.to_state_id(&Block::CALIBRATED_SCULK_SENSOR),
        )
        .await?,
    )
    .await?;
    test.set_block(&lamp_pos, lamp_state(false)).await?;

    for x in 2..=7 {
        test.set_block_default(&BlockPos::new(x, 1, 3), &Block::REDSTONE_WIRE)
            .await?;
    }
    test.set_block_default(&BlockPos::new(1, 1, 3), &Block::REDSTONE_BLOCK)
        .await?;

    test.set_block_default(&lever_support, &Block::STONE)
        .await?;
    let mut lever_props = LeverLikeProperties::default(&Block::LEVER);
    lever_props.face = AttachFace::Floor;
    lever_props.facing = HorizontalFacing::North;
    lever_props.powered = false;
    test.set_block(
        &lever_pos,
        rotated(&test, lever_props.to_state_id(&Block::LEVER)).await?,
    )
    .await?;

    test.start_sequence()
        .then_wait_until(
            move |test| async move { sensor_neighbors_ticking(&test, sensor_pos).await },
        )
        .then_idle(4)
        .then_execute(move |test| async move {
            assert_wire_power(&test, &BlockPos::new(7, 1, 3), 10, "calibration input").await?;
            // Trigger non-matching vibration: block_place (frequency 13).
            test.set_block_default(&place_pos, &Block::STONE).await
        })
        .then_idle(8)
        .then_execute(move |test| async move {
            assert_calibrated_phase(
                &test,
                &sensor_pos,
                SculkSensorPhase::Inactive,
                "ignore block_place (13)",
            )
            .await?;
            // Trigger matching vibration: block_activate (frequency 10).
            test.pull_lever(&lever_pos).await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            assert_calibrated_phase(
                &test,
                &sensor_pos,
                SculkSensorPhase::Active,
                "activate on lever pull (10)",
            )
            .await?;
            test.assert_block_state(&lamp_pos, lamp_state(true)).await
        })
        .then_idle(25)
        .then_execute(move |test| async move {
            assert_calibrated_phase(
                &test,
                &sensor_pos,
                SculkSensorPhase::Inactive,
                "deactivate after active + cooldown",
            )
            .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_shelf_reconnects_on_waterlogging(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    let first = BlockPos::new(1, 1, 2);
    let second = first.east();
    let third = second.east();
    let fourth = third.east();
    for (pos, block) in [
        (first, &Block::OAK_SHELF),
        (second, &Block::OAK_SHELF),
        (third, &Block::BIRCH_SHELF),
        (fourth, &Block::OAK_SHELF),
    ] {
        test.set_block(&pos, rotated(&test, block.default_state.id).await?)
            .await?;
        test.set_block_default(&pos.down(), &Block::REDSTONE_BLOCK)
            .await?;
    }

    let part = |id| AcaciaShelfLikeProperties::from_state_id(id).r#side_chain;
    test.assert_true(
        part(test.block_state_id(&second).await) == SideChainPart::Center
            && part(test.block_state_id(&fourth).await) == SideChainPart::Unconnected,
        "The first three shelves should form a chain",
    )?;
    test.set_air(&second).await?;
    let mut state = AcaciaShelfLikeProperties::from_state_id(test.block_state_id(&third).await);
    test.assert_true(
        state.r#side_chain == SideChainPart::Unconnected,
        "Breaking the middle shelf should split the chain",
    )?;

    // Waterlogging runs onPlace again, even without a power change.
    state.waterlogged = true;
    test.set_block(&third, state.to_state_id(&Block::BIRCH_SHELF))
        .await?;
    test.assert_true(
        part(test.block_state_id(&third).await) == SideChainPart::Right
            && part(test.block_state_id(&fourth).await) == SideChainPart::Left,
        "The last two shelves should reconnect",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_shelf_swaps_hotbar(test: GameTestContext) -> GameTestResult<()> {
    fn contents(inventory: &dyn Inventory, slots: usize) -> Vec<(&'static str, u8)> {
        (0..slots)
            .map(|slot| {
                let stack = inventory.get_stack(slot);
                (stack.item.registry_key, stack.item_count)
            })
            .collect()
    }

    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    // Unrotated shelves face north, so their left end is in the east.
    let left = BlockPos::new(3, 1, 3);
    let center = left.west();
    let right = center.west();
    let shelf_state = rotated(&test, Block::OAK_SHELF.default_state.id).await?;
    let front = AcaciaShelfLikeProperties::from_state_id(shelf_state)
        .facing
        .to_block_direction();
    for pos in [left, center, right] {
        test.set_block_default(&pos.down(), &Block::REDSTONE_BLOCK)
            .await?;
        test.set_block(&pos, shelf_state).await?;
    }
    test.set_container_item(&left, 2, "minecraft:diamond", 5)
        .await?;
    test.set_container_item(&center, 1, "minecraft:diamond", 7)
        .await?;
    test.set_container_item(&right, 0, "minecraft:diamond", 9)
        .await?;

    let simulated = test
        .spawn_simulated_player(
            "ShelfSwapper",
            Vector3::new(2.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(simulated.entity_id())
        .ok_or_else(|| test.fail("Missing shelf player"))?;
    // Slot 4 stays empty, so one shelf slot only gives an item back.
    for slot in (0..9).filter(|slot| *slot != 4) {
        player
            .inventory()
            .set_stack(slot, ItemStack::new(slot as u8 + 1, &Item::EMERALD));
    }

    let hotbar = || contents(player.inventory().as_ref(), 9);
    let shelves = |positions: &[BlockPos]| {
        let mut items = Vec::new();
        for pos in positions {
            let inventory = world
                .get_block_entity(&test.absolute_pos(pos))
                .and_then(<dyn BlockEntity>::get_inventory)
                .ok_or_else(|| test.fail_at(pos, "Missing shelf inventory"))?;
            items.extend(contents(inventory.as_ref(), 3));
        }
        Ok::<_, GameTestError>(items)
    };
    let hotbar_before = hotbar();
    let shelves_before = shelves(&[left, center, right])?;

    simulated.use_block_face(&test.absolute_pos(&center), front, Hand::Right)?;
    test.assert_true(
        shelves(&[left, center, right])? == hotbar_before && hotbar() == shelves_before,
        "Three shelves should swap the whole hotbar from left to right",
    )?;
    simulated.use_block_face(&test.absolute_pos(&right), front, Hand::Right)?;
    test.assert_true(
        shelves(&[left, center, right])? == shelves_before && hotbar() == hotbar_before,
        "Using another shelf of the chain should swap everything back",
    )?;

    test.set_air(&left).await?;
    simulated.use_block_face(&test.absolute_pos(&center), front, Hand::Right)?;
    test.assert_true(
        shelves(&[center, right])? == hotbar_before[3..]
            && hotbar() == [&hotbar_before[..3], &shelves_before[3..]].concat(),
        "Two shelves should only swap the last six hotbar slots",
    )?;
    test.succeed();
    Ok(())
}
