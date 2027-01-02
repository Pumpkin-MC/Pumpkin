use std::sync::{Arc, PoisonError};

use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{
        DispenserLikeProperties, Facing, HorizontalFacing, RedstoneOreLikeProperties,
        RepeaterLikeProperties, WallTorchLikeProperties,
    },
    data_component_impl::{ContainerImpl, ContainerLootImpl},
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::java::server::play::SlotActionType;
use pumpkin_util::{
    GameMode, Hand,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

use crate::{
    block::entities::BlockEntity,
    data::datapack::loot_table_loader::parse_loot_table,
    entity::{
        item::ItemEntity,
        mob::{MobEntity, spawn::EntitySpawnReason},
        player::Player,
    },
    server::server_test_manager::server_world,
    world::{
        World,
        loot::{LootContextParameters, generate_dynamic_loot_with_context},
    },
};

const LOOT_TABLE: &str = "minecraft:chests/simple_dungeon";

async fn rotated(test: &GameTestContext, state_id: BlockStateId) -> GameTestResult<BlockStateId> {
    test.world()
        .rotate_block_state(state_id, test.placement().rotation())
        .await
}

async fn is_lit(test: &GameTestContext, pos: &BlockPos) -> bool {
    RedstoneOreLikeProperties::from_state_id(test.block_state_id(pos).await).lit
}

fn spawns_on(test: &GameTestContext, floor: &BlockPos) -> GameTestResult<bool> {
    Ok(MobEntity::check_mob_spawn_rules(
        &EntityType::ZOMBIE,
        server_world(test)?.as_ref(),
        &test.absolute_pos(floor).up(),
        EntitySpawnReason::Natural,
    ))
}

async fn set_loot_box(
    test: &GameTestContext,
    pos: &BlockPos,
    loot_table: &str,
) -> GameTestResult<()> {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:shulker_box".to_string());
    nbt.put_string("LootTable", loot_table.to_string());
    nbt.put_long("LootTableSeed", 7);
    test.set_block_with_nbt(pos, Block::SHULKER_BOX.default_state.id, &nbt)
        .await
}

async fn is_packed(test: &GameTestContext, pos: &BlockPos) -> GameTestResult<bool> {
    let nbt = test
        .block_entity_nbt(pos)
        .await?
        .ok_or_else(|| test.fail_at(pos, "Missing shulker box"))?;
    Ok(nbt.get_string("LootTable") == Some(LOOT_TABLE))
}

fn player(world: &World, id: i32) -> GameTestResult<Arc<Player>> {
    world
        .get_player_by_id(id)
        .ok_or_else(|| GameTestError::World("Missing player".into()))
}

/// The shulker box items on the ground within a block of `pos`.
fn dropped_boxes(world: &World, pos: Vector3<f64>) -> Vec<ItemStack> {
    world
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .filter(|entity| entity.get_entity().pos.load().squared_distance_to_vec(&pos) < 1.0)
        .map(|entity| {
            entity
                .get_item_stack()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        })
        .filter(|stack| stack.item == &Item::SHULKER_BOX)
        .collect()
}

/// Neither a shift click nor a number key puts a shulker box into another one.
pub(super) async fn test_shulker_box_refuses_shulker_boxes(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    let pos = BlockPos::new(1, 1, 1);
    let user = test
        .spawn_simulated_player("BoxNester", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let player = player(server_world(&test)?.as_ref(), user.entity_id())?;
    user.set_selected_hotbar_slot(0)?;

    for (item, fits) in [(&Item::SHULKER_BOX, false), (&Item::DIAMOND, true)] {
        for (slot, action) in [(54, SlotActionType::QuickMove), (0, SlotActionType::Swap)] {
            test.set_block_default(&pos, &Block::AIR).await?;
            test.set_block_default(&pos, &Block::SHULKER_BOX).await?;
            user.set_held_item(Hand::Right, ItemStack::new(1, item))?;
            user.use_block(&test.absolute_pos(&pos), Hand::Right)?;
            let handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .on_slot_click(slot, 0, action.clone(), player.as_ref());
            player.close_handled_screen();
            test.assert_true(
                test.assert_container_empty(&pos).await.is_ok() != fits,
                format!("{} in a shulker box by {action:?}", item.registry_key),
            )?;
        }
    }
    test.succeed();
    Ok(())
}

/// The dropped box carries the contents, so an open menu would duplicate them.
pub(super) async fn test_shulker_box_closes_when_broken(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    let pos = BlockPos::new(1, 1, 1);
    test.set_block_default(&pos, &Block::SHULKER_BOX).await?;
    let user = test
        .spawn_simulated_player("BoxLooker", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let world = server_world(&test)?;
    let player = player(&world, user.entity_id())?;
    let absolute = test.absolute_pos(&pos);
    user.use_block(&absolute, Hand::Right)?;
    test.assert_true(
        player.open_container_pos.load() == Some(absolute),
        "The box didn't open",
    )?;
    world.break_block(
        &absolute,
        None,
        pumpkin_world::world::BlockFlags::NOTIFY_ALL,
    );
    test.succeed_when(move |test| {
        let player = player.clone();
        async move {
            test.assert_true(
                player.open_container_pos.load().is_none(),
                "The menu of a broken box stayed open",
            )
        }
    })
}

/// The loot is rolled when a player or a hopper looks inside, and an unopened box keeps its loot
/// table as an item.
pub(super) async fn test_shulker_box_loot_table(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(9, 4, 5).await?;
    test.build_floor(9, 5, &Block::STONE).await?;
    let world = server_world(&test)?;
    let survival = test
        .spawn_simulated_player(
            "LootBoxOpener",
            Vector3::new(4.5, 1.0, 3.5),
            GameMode::Survival,
        )
        .await?;

    let opened = BlockPos::new(1, 1, 1);
    set_loot_box(&test, &opened, LOOT_TABLE).await?;
    test.assert_true(is_packed(&test, &opened).await?, "The loot table was lost")?;
    survival.use_block(&test.absolute_pos(&opened), Hand::Right)?;
    player(&world, survival.entity_id())?.close_handled_screen();
    test.assert_false(
        is_packed(&test, &opened).await? || test.assert_container_empty(&opened).await.is_ok(),
        "Opening the box didn't roll its loot",
    )?;

    let carried = BlockPos::new(3, 1, 1);
    set_loot_box(&test, &carried, LOOT_TABLE).await?;
    world.break_block(
        &test.absolute_pos(&carried),
        None,
        pumpkin_world::world::BlockFlags::NOTIFY_ALL,
    );
    let drops = dropped_boxes(&world, test.absolute_pos(&carried).to_centered_f64());
    test.assert_true(
        matches!(drops.as_slice(), [stack] if stack
            .get_data_component::<ContainerLootImpl>()
            .is_some_and(|loot| loot.loot_table == LOOT_TABLE && loot.seed == 7)),
        "The item of an unopened box must keep its loot table",
    )?;

    let creative = BlockPos::new(5, 1, 1);
    set_loot_box(&test, &creative, LOOT_TABLE).await?;
    survival.set_gamemode(GameMode::Creative)?;
    survival.break_block(&test.absolute_pos(&creative))?;
    let drops = dropped_boxes(&world, test.absolute_pos(&creative).to_centered_f64());
    test.assert_true(
        matches!(drops.as_slice(), [stack]
            if stack.get_data_component::<ContainerImpl>().is_some()),
        "Creative mode must drop one box with the rolled loot",
    )?;

    let empty = BlockPos::new(1, 1, 3);
    set_loot_box(&test, &empty, "minecraft:missing").await?;
    survival.break_block(&test.absolute_pos(&empty))?;
    test.assert_true(
        dropped_boxes(&world, test.absolute_pos(&empty).to_centered_f64()).is_empty(),
        "Creative mode must drop nothing when the loot rolled nothing",
    )?;

    let spilled = BlockPos::new(7, 1, 3);
    set_loot_box(&test, &spilled, LOOT_TABLE).await?;
    let table = parse_loot_table(
        r#"{"pools":[{"entries":[{"type":"minecraft:dynamic","name":"minecraft:contents"}]}]}"#,
    )
    .ok_or_else(|| test.fail_at(&spilled, "Invalid loot table"))?;
    let position = test.absolute_pos(&spilled);
    let params = LootContextParameters {
        world: Some(&world),
        position: Some(position.to_centered_f64()),
        ..Default::default()
    };
    let contents = generate_dynamic_loot_with_context(&table, 0, &params);
    let inventory = world
        .get_block_entity(&position)
        .and_then(BlockEntity::get_inventory)
        .ok_or_else(|| test.fail_at(&spilled, "Missing shulker box"))?;
    let expected: Vec<_> = (0..inventory.size())
        .map(|slot| inventory.get_stack(slot))
        .filter(|stack| !stack.is_empty())
        .collect();
    test.assert_true(
        !expected.is_empty()
            && contents.len() == expected.len()
            && contents
                .iter()
                .zip(&expected)
                .all(|(drop, stack)| drop.are_equal(stack)),
        "The contents drop must roll the loot and give what is in the box",
    )?;

    let drained = BlockPos::new(7, 2, 1);
    let hopper = BlockPos::new(7, 1, 1);
    test.set_block_default(&hopper, &Block::HOPPER).await?;
    set_loot_box(&test, &drained, LOOT_TABLE).await?;
    test.succeed_when(move |test| async move {
        test.assert_false(
            test.assert_container_empty(&hopper).await.is_ok(),
            "The hopper didn't get any loot",
        )
    })
}

/// The lid pushes what stands on it, carries it while open and holds nothing on its open sides.
/// An open box doesn't pass on redstone power.
pub(super) async fn test_shulker_box_open_lid(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let world = server_world(&test)?;
    let opener = test
        .spawn_simulated_player("LidOpener", Vector3::new(3.5, 1.0, 5.5), GameMode::Survival)
        .await?;

    let carrying = BlockPos::new(1, 1, 3);
    test.set_block_default(&carrying, &Block::SHULKER_BOX)
        .await?;
    let stand = test
        .spawn_entity("minecraft:armor_stand", Vector3::new(1.5, 2.0, 3.5))
        .await?;
    let stand = world
        .get_entity_by_id(stand.entity_id())
        .ok_or_else(|| GameTestError::World("Missing armor stand".into()))?;
    let closed_y = stand.get_entity().pos.load().y;

    // A torch on the side of the box, the box opens upwards.
    let supporting = BlockPos::new(4, 1, 3);
    let side_torch = BlockPos::new(5, 1, 3);
    test.set_block_default(&supporting, &Block::SHULKER_BOX)
        .await?;
    let mut torch = WallTorchLikeProperties::default(&Block::WALL_TORCH);
    torch.facing = HorizontalFacing::East;
    let torch = rotated(&test, torch.to_state_id(&Block::WALL_TORCH)).await?;
    test.set_block(&side_torch, torch).await?;

    let lamp = BlockPos::new(4, 1, 2);
    test.set_block_default(&lamp, &Block::REDSTONE_LAMP).await?;
    let mut repeater = RepeaterLikeProperties::default(&Block::REPEATER);
    repeater.facing = HorizontalFacing::West;
    let repeater = rotated(&test, repeater.to_state_id(&Block::REPEATER)).await?;
    test.set_block(&BlockPos::new(3, 1, 3), repeater).await?;
    test.set_block_default(&BlockPos::new(2, 1, 3), &Block::REDSTONE_BLOCK)
        .await?;

    let id = opener.entity_id();
    let first_opener = opener.clone();
    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| {
            let opener = first_opener.clone();
            async move {
                test.assert_block_present(&side_torch, &Block::WALL_TORCH)
                    .await?;
                test.assert_true(is_lit(&test, &lamp).await, "A closed box conducts power")?;
                test.assert_true(spawns_on(&test, &supporting)?, "Mobs spawn on a closed box")?;
                opener.use_block(&test.absolute_pos(&supporting), Hand::Right)
            }
        })
        .then_idle(12)
        .then_execute(move |test| {
            let opener = opener.clone();
            async move {
                test.assert_block_present(&side_torch, &Block::AIR).await?;
                test.assert_false(is_lit(&test, &lamp).await, "An open box conducts no power")?;
                test.assert_false(
                    spawns_on(&test, &supporting)?,
                    "No mob spawns on an open box",
                )?;
                player(server_world(&test)?.as_ref(), id)?.close_handled_screen();
                opener.use_block(&test.absolute_pos(&carrying), Hand::Right)
            }
        })
        .then_idle(20)
        .then_execute(move |test| {
            let stand = stand.clone();
            async move {
                let raised = stand.get_entity().pos.load().y - closed_y;
                test.assert_true(
                    (raised - 0.5).abs() < 0.01,
                    format!("The lid must carry the armor stand 0.5 blocks up, found {raised}"),
                )?;
                player(server_world(&test)?.as_ref(), id)?.close_handled_screen();
                Ok(())
            }
        })
        .then_idle(20)
        .then_execute(move |test| async move {
            let near = BoundingBox::from_block(&test.absolute_pos(&BlockPos::new(3, 1, 3)));
            let world = server_world(&test)?;
            test.assert_true(
                world
                    .open_shulker_boxes
                    .near(&near.expand(2.0, 0.0, 2.0))
                    .is_empty(),
                "A closed box must not count as open",
            )
        })
        .then_succeed();
    Ok(())
}

/// Vanilla `BlockItem.canPlace` also holds for a dispenser: no box into an entity.
pub(super) async fn test_shulker_box_dispensed_into_entity(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 3).await?;
    test.build_floor(5, 3, &Block::STONE).await?;
    let mut dispenser = DispenserLikeProperties::default(&Block::DISPENSER);
    dispenser.facing = Facing::Up;
    let pos = BlockPos::new(1, 1, 1);
    let target = pos.up();
    test.set_block(&pos, dispenser.to_state_id(&Block::DISPENSER))
        .await?;
    test.set_container_item(&pos, 0, "minecraft:shulker_box", 1)
        .await?;
    test.spawn_entity("minecraft:armor_stand", Vector3::new(1.5, 2.0, 1.5))
        .await?;
    test.set_block_default(&BlockPos::new(2, 1, 1), &Block::REDSTONE_BLOCK)
        .await?;
    test.start_sequence()
        .then_idle(6)
        .then_execute(move |test| async move {
            test.assert_block_present(&target, &Block::AIR).await?;
            test.assert_container_contains_count(&pos, "minecraft:shulker_box", 1)
                .await
        })
        .then_succeed();
    Ok(())
}
