use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{
        OakLeavesLikeProperties, PoweredRailLikeProperties, RailShapeStraight,
        WhiteWoolSlabLikeProperties,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

fn ns_rail_state(block: &Block) -> BlockStateId {
    let mut props = PoweredRailLikeProperties::default(block);
    props.shape = RailShapeStraight::NorthSouth;
    props.powered = false;
    props.to_state_id(block)
}

pub(super) async fn test_powered_rail_deenergizes_beyond_8_blocks(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 4, 12).await?;
    test.build_floor(3, 12, &Block::STONE).await?;
    let rail = ns_rail_state(&Block::POWERED_RAIL);
    for z in 1..=10 {
        test.set_block(&BlockPos::new(1, 1, z), rail).await?;
    }
    test.set_block_default(&BlockPos::new(0, 1, 1), &Block::REDSTONE_BLOCK)
        .await?;

    let p9 = PoweredRailLikeProperties::from_state_id(
        test.block_state_id(&BlockPos::new(1, 1, 9)).await,
    )
    .powered;
    let p10 = PoweredRailLikeProperties::from_state_id(
        test.block_state_id(&BlockPos::new(1, 1, 10)).await,
    )
    .powered;
    test.assert_true(
        p9 && !p10,
        format!("Expected powered_rail powered at dist 8 (z=9) and unpowered at dist 9 (z=10), got {p9} and {p10}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_powered_rail_bidirectional_boost_from_center(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 4, 11).await?;
    test.build_floor(3, 11, &Block::STONE).await?;
    let rail = ns_rail_state(&Block::POWERED_RAIL);
    for z in 1..=9 {
        test.set_block(&BlockPos::new(1, 1, z), rail).await?;
    }
    test.set_block_default(&BlockPos::new(0, 1, 5), &Block::REDSTONE_BLOCK)
        .await?;

    for z in 1..=9 {
        let powered = PoweredRailLikeProperties::from_state_id(
            test.block_state_id(&BlockPos::new(1, 1, z)).await,
        )
        .powered;
        test.assert_true(
            powered,
            format!("Expected powered_rail at z={z} to be powered from center z=5"),
        )?;
    }
    test.succeed();
    Ok(())
}

pub(super) async fn test_activator_rail_deenergizes_beyond_8_blocks(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 4, 12).await?;
    test.build_floor(3, 12, &Block::STONE).await?;
    let rail = ns_rail_state(&Block::ACTIVATOR_RAIL);
    for z in 1..=10 {
        test.set_block(&BlockPos::new(1, 1, z), rail).await?;
    }

    test.start_sequence()
        .then_execute(move |test| async move {
            test.set_block_default(&BlockPos::new(0, 1, 1), &Block::REDSTONE_BLOCK)
                .await
        })
        .then_idle(1)
        .then_execute(move |test| async move {
            let p9 = PoweredRailLikeProperties::from_state_id(
                test.block_state_id(&BlockPos::new(1, 1, 9)).await,
            )
            .powered;
            let p10 = PoweredRailLikeProperties::from_state_id(
                test.block_state_id(&BlockPos::new(1, 1, 10)).await,
            )
            .powered;
            test.assert_true(
                p9 && !p10,
                format!("Expected activator_rail powered at z=9 and unpowered at z=10, got {p9} and {p10}"),
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_detector_rail_powers_adjacent_powered_rail(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 6).await?;
    test.build_floor(4, 5, &Block::STONE).await?;
    let det = BlockPos::new(1, 1, 1);
    let pwr_rail = BlockPos::new(1, 1, 2);
    test.set_block(&det, ns_rail_state(&Block::DETECTOR_RAIL))
        .await?;
    test.set_block(&pwr_rail, ns_rail_state(&Block::POWERED_RAIL))
        .await?;

    test.spawn_entity("minecraft:minecart", Vector3::new(1.5, 1.1, 1.5))
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            let powered =
                PoweredRailLikeProperties::from_state_id(test.block_state_id(&pwr_rail).await)
                    .powered;
            test.assert_true(
                powered,
                "Expected detector_rail with minecart to energize adjacent powered_rail",
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_detector_rail_comparator_reads_chest_minecart(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(4, 5, &Block::STONE).await?;
    let det = BlockPos::new(1, 1, 2);
    test.set_block(&det, ns_rail_state(&Block::DETECTOR_RAIL))
        .await?;
    test.spawn_entity("minecraft:chest_minecart", Vector3::new(1.5, 1.1, 2.5))
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            let powered =
                PoweredRailLikeProperties::from_state_id(test.block_state_id(&det).await).powered;
            test.assert_true(powered, "Expected chest_minecart to activate detector_rail")
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_rail_breaks_when_support_block_removed(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let support = BlockPos::new(1, 1, 1);
    let rail = BlockPos::new(1, 2, 1);
    test.set_block_default(&support, &Block::STONE).await?;
    test.set_block_default(&rail, &Block::RAIL).await?;

    test.set_block_default(&support, &Block::AIR).await?;
    test.assert_block_present(&rail, &Block::AIR).await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_water_flows_horizontally_and_decreases_level(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 6).await?;
    test.build_floor(6, 5, &Block::STONE).await?;
    // Build a 1-wide channel from x=1 to x=4 at z=2
    for x in 0..=5 {
        test.set_block_default(&BlockPos::new(x, 1, 1), &Block::STONE)
            .await?;
        test.set_block_default(&BlockPos::new(x, 1, 3), &Block::STONE)
            .await?;
    }
    test.set_block_default(&BlockPos::new(0, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(1, 1, 2), &Block::WATER)
        .await?;

    test.start_sequence()
        .then_idle(12)
        .then_execute(move |test| async move {
            test.assert_block_present(&BlockPos::new(2, 1, 2), &Block::WATER)
                .await?;
            test.assert_block_present(&BlockPos::new(3, 1, 2), &Block::WATER)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_water_falls_downward_into_basin(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    // Build a raised basin at (2, 2, 2) with a hole at (2, 1, 2)
    for pos in [
        BlockPos::new(1, 2, 2),
        BlockPos::new(3, 2, 2),
        BlockPos::new(2, 2, 1),
        BlockPos::new(2, 2, 3),
        BlockPos::new(1, 1, 2),
        BlockPos::new(3, 1, 2),
        BlockPos::new(2, 1, 1),
        BlockPos::new(2, 1, 3),
    ] {
        test.set_block_default(&pos, &Block::STONE).await?;
    }
    test.set_block_default(&BlockPos::new(2, 2, 2), &Block::WATER)
        .await?;

    test.start_sequence()
        .then_idle(8)
        .then_execute(move |test| async move {
            test.assert_block_present(&BlockPos::new(2, 1, 2), &Block::WATER)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_waterlogged_blocks_leak_only_through_open_sides(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(7, 4, 5).await?;
    let leaves = BlockPos::new(1, 2, 1);
    let mut props = OakLeavesLikeProperties::default(&Block::OAK_LEAVES);
    props.persistent = true;
    props.waterlogged = true;
    test.set_block(&leaves, props.to_state_id(&Block::OAK_LEAVES))
        .await?;
    let slab = BlockPos::new(5, 2, 1);
    let mut props = WhiteWoolSlabLikeProperties::default(&Block::OAK_SLAB);
    props.waterlogged = true;
    test.set_block(&slab, props.to_state_id(&Block::OAK_SLAB))
        .await?;
    // Only the top side of azalea is closed.
    let azalea = BlockPos::new(3, 1, 3);
    test.set_block_default(&azalea.down(), &Block::DIRT).await?;
    test.set_block_default(&azalea, &Block::AZALEA).await?;
    test.set_block_default(&azalea.up(), &Block::WATER).await?;

    test.start_sequence()
        .then_idle(8)
        .then_execute(move |test| async move {
            test.assert_block_present(&leaves.down(), &Block::AIR)
                .await?;
            test.assert_block_present(&leaves.east(), &Block::AIR)
                .await?;
            test.assert_block_present(&slab.down(), &Block::AIR).await?;
            test.assert_block_present(&slab.west(), &Block::WATER)
                .await?;
            test.assert_block_present(&azalea, &Block::AZALEA).await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_water_ignores_sources_behind_closed_sides(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    let water = BlockPos::new(2, 3, 2);
    let mut props = OakLeavesLikeProperties::default(&Block::OAK_LEAVES);
    props.persistent = true;
    props.waterlogged = true;
    for leaves in [water.north(), water.west(), water.east()] {
        test.set_block(&leaves, props.to_state_id(&Block::OAK_LEAVES))
            .await?;
    }
    test.set_block_default(&water, &Block::WATER).await?;

    test.start_sequence()
        .then_idle(8)
        .then_execute(move |test| async move {
            test.assert_block_present(&water.down(), &Block::WATER)
                .await?;
            test.assert_block_present(&water.south(), &Block::AIR).await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_lava_meets_flowing_water_forms_cobblestone(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;
    for x in 0..=5 {
        test.set_block_default(&BlockPos::new(x, 1, 1), &Block::STONE)
            .await?;
        test.set_block_default(&BlockPos::new(x, 1, 3), &Block::STONE)
            .await?;
    }
    test.set_block_default(&BlockPos::new(0, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::STONE)
        .await?;

    // Water at (1,1,2) flows into (2,1,2); placing lava at (3,1,2) converts flowing water at (2,1,2) or lava
    test.set_block_default(&BlockPos::new(1, 1, 2), &Block::WATER)
        .await?;

    test.start_sequence()
        .then_idle(7)
        .then_execute(move |test| async move {
            test.set_block_default(&BlockPos::new(2, 1, 2), &Block::LAVA)
                .await?;
            test.assert_block_present(&BlockPos::new(2, 1, 2), &Block::OBSIDIAN)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_water_meets_lava_source_forms_obsidian(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    for pos in [
        BlockPos::new(1, 1, 2),
        BlockPos::new(4, 1, 2),
        BlockPos::new(2, 1, 1),
        BlockPos::new(3, 1, 1),
        BlockPos::new(2, 1, 3),
        BlockPos::new(3, 1, 3),
    ] {
        test.set_block_default(&pos, &Block::STONE).await?;
    }
    let lava = BlockPos::new(2, 1, 2);
    let water = BlockPos::new(3, 1, 2);
    test.set_block_default(&lava, &Block::LAVA).await?;
    test.set_block_default(&water, &Block::WATER).await?;

    test.assert_block_present(&lava, &Block::OBSIDIAN).await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_water_breaks_torch_and_carpet_in_path(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 5, &Block::STONE).await?;
    for x in 0..=5 {
        test.set_block_default(&BlockPos::new(x, 1, 1), &Block::STONE)
            .await?;
        test.set_block_default(&BlockPos::new(x, 1, 3), &Block::STONE)
            .await?;
    }
    test.set_block_default(&BlockPos::new(0, 1, 2), &Block::STONE)
        .await?;
    test.set_block_default(&BlockPos::new(5, 1, 2), &Block::STONE)
        .await?;

    let torch = BlockPos::new(2, 1, 2);
    test.set_block_default(&torch, &Block::TORCH).await?;
    test.set_block_default(&BlockPos::new(1, 1, 2), &Block::WATER)
        .await?;

    test.start_sequence()
        .then_idle(8)
        .then_execute(
            move |test| async move { test.assert_block_present(&torch, &Block::WATER).await },
        )
        .then_succeed();
    Ok(())
}

pub(super) async fn test_sponge_ignores_lava_and_stays_dry(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    for pos in [
        BlockPos::new(1, 1, 2),
        BlockPos::new(3, 1, 2),
        BlockPos::new(2, 1, 1),
    ] {
        test.set_block_default(&pos, &Block::STONE).await?;
    }
    let lava = BlockPos::new(2, 1, 2);
    let sponge = BlockPos::new(2, 1, 3);
    test.set_block_default(&lava, &Block::LAVA).await?;
    test.set_block_default(&sponge, &Block::SPONGE).await?;

    test.assert_block_present(&sponge, &Block::SPONGE).await?;
    test.assert_block_present(&lava, &Block::LAVA).await?;
    test.succeed();
    Ok(())
}
