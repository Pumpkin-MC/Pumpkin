use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{
        CrafterLikeProperties, FacingHopper, FurnaceLikeProperties, HopperLikeProperties,
        Orientation,
    },
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

fn hopper_state(facing: FacingHopper, enabled: bool) -> BlockStateId {
    let mut props = HopperLikeProperties::default(&Block::HOPPER);
    props.facing = facing;
    props.enabled = enabled;
    props.to_state_id(&Block::HOPPER)
}

pub(super) async fn test_hopper_pulls_item_entity_from_above(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let hopper = BlockPos::new(1, 1, 1);
    test.set_block(&hopper, hopper_state(FacingHopper::Down, true))
        .await?;
    test.spawn_item_at("minecraft:emerald", 1, Vector3::new(1.5, 2.2, 1.5))
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&hopper, "minecraft:emerald", 1)
                .await?;
            test.assert_entity_not_present("minecraft:item").await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_pulls_from_chest_above(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let hopper = BlockPos::new(1, 1, 1);
    let top_chest = BlockPos::new(1, 2, 1);
    test.set_block(&hopper, hopper_state(FacingHopper::North, true))
        .await?;
    test.set_block_default(&top_chest, &Block::CHEST).await?;
    test.set_container_item(&top_chest, 0, "minecraft:gold_ingot", 2)
        .await?;

    test.start_sequence()
        .then_idle(12)
        .then_execute(move |test| async move {
            test.assert_container_empty(&top_chest).await?;
            test.assert_container_contains_count(&hopper, "minecraft:gold_ingot", 2)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_pushes_sideways_into_barrel(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let hopper = BlockPos::new(1, 1, 1);
    let barrel = BlockPos::new(2, 1, 1);
    test.set_block_default(&barrel, &Block::BARREL).await?;
    test.set_block(&hopper, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_container_item(&hopper, 0, "minecraft:lapis_lazuli", 2)
        .await?;

    test.start_sequence()
        .then_idle(12)
        .then_execute(move |test| async move {
            test.assert_container_empty(&hopper).await?;
            test.assert_container_contains_count(&barrel, "minecraft:lapis_lazuli", 2)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_chain_three_hoppers_to_chest(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 4, 5).await?;
    test.build_floor(6, 4, &Block::STONE).await?;
    let h1 = BlockPos::new(1, 1, 1);
    let h2 = BlockPos::new(2, 1, 1);
    let h3 = BlockPos::new(3, 1, 1);
    let chest = BlockPos::new(4, 1, 1);

    test.set_block_default(&chest, &Block::CHEST).await?;
    test.set_block(&h3, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_block(&h2, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_block(&h1, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_container_item(&h1, 0, "minecraft:quartz", 1)
        .await?;

    test.start_sequence()
        .then_idle(20)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&chest, "minecraft:quartz", 1)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_locked_by_redstone_stops_transfer(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let hopper = BlockPos::new(1, 1, 1);
    let chest = BlockPos::new(2, 1, 1);
    test.set_block_default(&chest, &Block::CHEST).await?;
    test.set_block(&hopper, hopper_state(FacingHopper::East, true))
        .await?;
    // Power hopper from above before inserting item
    test.set_block_default(&BlockPos::new(1, 2, 1), &Block::REDSTONE_BLOCK)
        .await?;
    test.set_container_item(&hopper, 0, "minecraft:amethyst_shard", 2)
        .await?;

    test.start_sequence()
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_container_empty(&chest).await?;
            test.assert_container_contains_count(&hopper, "minecraft:amethyst_shard", 2)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_unlocked_resumes_transfer(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let hopper = BlockPos::new(1, 1, 1);
    let chest = BlockPos::new(2, 1, 1);
    let power = BlockPos::new(1, 2, 1);
    test.set_block_default(&chest, &Block::CHEST).await?;
    test.set_block(&hopper, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_block_default(&power, &Block::REDSTONE_BLOCK)
        .await?;
    test.set_container_item(&hopper, 0, "minecraft:redstone", 1)
        .await?;

    test.start_sequence()
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_container_empty(&chest).await?;
            test.set_block_default(&power, &Block::AIR).await
        })
        .then_idle(10)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&chest, "minecraft:redstone", 1)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_shelf_transfers(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 5).await?;
    test.build_floor(7, 4, &Block::STONE).await?;

    // Pulls every slot out of a shelf.
    let source = BlockPos::new(1, 2, 1);
    test.set_block_default(&source, &Block::OAK_SHELF).await?;
    test.set_container_item(&source, 0, "minecraft:diamond", 2)
        .await?;
    test.set_container_item(&source, 2, "minecraft:emerald", 1)
        .await?;

    // Pushes into the first shelf slot with room.
    let target = BlockPos::new(3, 1, 1);
    test.set_block_default(&target, &Block::OAK_SHELF).await?;
    test.set_container_item(&target, 0, "minecraft:emerald", 1)
        .await?;

    // No slot of this hopper fits the shelf items, so they go back.
    let blocked = BlockPos::new(5, 2, 1);
    test.set_block_default(&blocked, &Block::OAK_SHELF).await?;
    test.set_container_item(&blocked, 0, "minecraft:diamond", 1)
        .await?;
    test.set_container_item(&blocked, 1, "minecraft:emerald", 10)
        .await?;

    for hopper in [source.down(), target.up(), blocked.down()] {
        test.set_block(&hopper, hopper_state(FacingHopper::Down, true))
            .await?;
    }
    test.set_container_item(&target.up(), 0, "minecraft:diamond", 3)
        .await?;
    for slot in 0..5 {
        test.set_container_item(&blocked.down(), slot, "minecraft:cobblestone", 1)
            .await?;
    }

    test.start_sequence()
        .then_idle(40)
        .then_execute(move |test| async move {
            test.assert_container_empty(&source).await?;
            test.assert_container_empty(&target.up()).await?;
            for (pos, item, count) in [
                (source.down(), "minecraft:diamond", 2),
                (source.down(), "minecraft:emerald", 1),
                (target, "minecraft:emerald", 1),
                (target, "minecraft:diamond", 3),
                (blocked, "minecraft:diamond", 1),
                (blocked, "minecraft:emerald", 10),
                (blocked.down(), "minecraft:cobblestone", 5),
            ] {
                test.assert_container_contains_count(&pos, item, count)
                    .await?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_hopper_feeds_furnace_top_and_side(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let furnace = BlockPos::new(2, 1, 1);
    let top_hopper = BlockPos::new(2, 2, 1);
    let side_hopper = BlockPos::new(1, 1, 1);

    test.set_block_default(&furnace, &Block::FURNACE).await?;
    test.set_block(&top_hopper, hopper_state(FacingHopper::Down, true))
        .await?;
    test.set_block(&side_hopper, hopper_state(FacingHopper::East, true))
        .await?;
    test.set_container_item(&top_hopper, 0, "minecraft:raw_iron", 1)
        .await?;

    test.start_sequence()
        .then_idle(4)
        .then_execute(move |test| async move {
            test.set_container_item(&side_hopper, 0, "minecraft:coal", 1)
                .await
        })
        .then_idle(6)
        .then_execute(move |test| async move {
            let lit = FurnaceLikeProperties::from_state_id(test.block_state_id(&furnace).await).lit;
            test.assert_true(
                lit,
                "Expected furnace fed by top (input) and side (fuel) hoppers to ignite",
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_blast_furnace_smelts_raw_iron(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let bf = BlockPos::new(1, 1, 1);
    test.set_block_default(&bf, &Block::BLAST_FURNACE).await?;
    test.set_container_item(&bf, 0, "minecraft:raw_iron", 1)
        .await?;
    test.set_container_item(&bf, 1, "minecraft:coal", 1).await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            let lit = FurnaceLikeProperties::from_state_id(test.block_state_id(&bf).await).lit;
            test.assert_true(
                lit,
                "Expected blast_furnace to ignite with raw_iron and coal",
            )
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_smoker_cooks_raw_beef(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let smoker = BlockPos::new(1, 1, 1);
    test.set_block_default(&smoker, &Block::SMOKER).await?;
    test.set_container_item(&smoker, 0, "minecraft:beef", 1)
        .await?;
    test.set_container_item(&smoker, 1, "minecraft:coal", 1)
        .await?;

    test.start_sequence()
        .then_idle(2)
        .then_execute(move |test| async move {
            let lit = FurnaceLikeProperties::from_state_id(test.block_state_id(&smoker).await).lit;
            test.assert_true(lit, "Expected smoker to ignite with raw beef and coal")
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_crafter_crafts_iron_ingot_from_nuggets(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let crafter = BlockPos::new(1, 1, 1);
    let chest = BlockPos::new(2, 1, 1);
    let mut props = CrafterLikeProperties::default(&Block::CRAFTER);
    props.orientation = Orientation::EastUp;
    test.set_block(&crafter, props.to_state_id(&Block::CRAFTER))
        .await?;
    test.set_block_default(&chest, &Block::CHEST).await?;

    for slot in 0..9 {
        test.set_container_item(&crafter, slot, "minecraft:iron_nugget", 1)
            .await?;
    }
    test.set_block_default(&BlockPos::new(1, 2, 1), &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&chest, "minecraft:iron_ingot", 1)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_crafter_disabled_slots_skip_items(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let crafter = BlockPos::new(1, 1, 1);
    let chest = BlockPos::new(2, 1, 1);
    let mut props = CrafterLikeProperties::default(&Block::CRAFTER);
    props.orientation = Orientation::EastUp;
    test.set_block(&crafter, props.to_state_id(&Block::CRAFTER))
        .await?;
    test.set_block_default(&chest, &Block::CHEST).await?;

    // Two planks vertically craft 4 sticks
    test.set_container_item(&crafter, 0, "minecraft:oak_planks", 1)
        .await?;
    test.set_container_item(&crafter, 3, "minecraft:oak_planks", 1)
        .await?;
    test.set_block_default(&BlockPos::new(1, 2, 1), &Block::REDSTONE_BLOCK)
        .await?;

    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_container_contains_count(&chest, "minecraft:stick", 4)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_barrel_and_trapped_chest_inventories(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 4, &Block::STONE).await?;
    let barrel = BlockPos::new(1, 1, 1);
    let trapped = BlockPos::new(3, 1, 1);
    test.set_block_default(&barrel, &Block::BARREL).await?;
    test.set_block_default(&trapped, &Block::TRAPPED_CHEST)
        .await?;

    test.set_container_item(&barrel, 0, "minecraft:diamond", 4)
        .await?;
    test.set_container_item(&trapped, 0, "minecraft:emerald", 6)
        .await?;

    test.assert_container_contains_count(&barrel, "minecraft:diamond", 4)
        .await?;
    test.assert_container_contains_count(&trapped, "minecraft:emerald", 6)
        .await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_block_entity_replacement(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    let pos = BlockPos::new(1, 1, 1);
    test.set_block_default(&pos, &Block::RED_SHULKER_BOX)
        .await?;
    test.set_container_item(&pos, 0, "minecraft:diamond", 5)
        .await?;
    test.set_block_default(&pos, &Block::BLUE_SHULKER_BOX)
        .await?;
    test.assert_container_empty(&pos).await?;

    test.set_block_default(&pos, &Block::COPPER_CHEST).await?;
    test.set_container_item(&pos, 0, "minecraft:diamond", 5)
        .await?;
    test.set_block_default(&pos, &Block::EXPOSED_COPPER_CHEST)
        .await?;
    test.assert_container_contains_count(&pos, "minecraft:diamond", 5)
        .await?;

    let mut statue = NbtCompound::new();
    statue.put_string("id", "minecraft:copper_golem_statue".to_string());
    statue.put_string("custom_name", "Copper".to_string());
    test.set_block_with_nbt(&pos, Block::COPPER_GOLEM_STATUE.default_state.id, &statue)
        .await?;
    test.set_block_default(&pos, &Block::WAXED_COPPER_GOLEM_STATUE)
        .await?;
    if test
        .block_entity_nbt(&pos)
        .await?
        .as_ref()
        .and_then(|nbt| nbt.get_compound("components"))
        .and_then(|components| components.get("minecraft:custom_name"))
        .is_none()
    {
        return Err(test.fail_at(&pos, "Waxing removed the statue name"));
    }
    test.succeed();
    Ok(())
}
