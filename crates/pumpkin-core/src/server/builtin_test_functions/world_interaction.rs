use std::borrow::Cow;

use pumpkin_data::{
    Block, Enchantment,
    block_properties::OakTrapdoorLikeProperties,
    data_component::DataComponent,
    data_component_impl::{DataComponentImpl, PaintingVariantImpl},
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    painting_variant::PaintingVariant,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, Hand, PermissionLvl,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

use crate::entity::EntityBase;
use crate::entity::decoration::painting::PaintingEntity;
use crate::server::server_test_manager::server_world;
use crate::world::BlockFlags;

pub(super) async fn test_world_block_use_and_break(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let trapdoor_pos = BlockPos::new(2, 1, 3);
    let break_pos = BlockPos::new(1, 2, 2);
    test.set_block_default(&trapdoor_pos, &Block::OAK_TRAPDOOR)
        .await?;
    test.set_block_default(&break_pos, &Block::GOLD_BLOCK)
        .await?;

    let player = test
        .spawn_simulated_player(
            "WorldTester",
            Vector3::new(2.5, 1.0, 2.5),
            GameMode::Creative,
        )
        .await?;
    player.use_block(&test.absolute_pos(&trapdoor_pos), Hand::Right)?;
    test.assert_true(
        OakTrapdoorLikeProperties::from_state_id(test.block_state_id(&trapdoor_pos).await).open,
        "Right click did not open the oak trapdoor",
    )?;

    player.set_permission_level(PermissionLvl::Four)?;
    let world_break_pos = test.absolute_pos(&break_pos);
    let broken = player.break_block(&world_break_pos)?;
    test.assert_true(
        broken && test.block_state_id(&break_pos).await == Block::AIR.default_state.id,
        "Creative player did not break the gold block",
    )?;
    test.assert_item_entity_count("minecraft:gold_block", &break_pos, 1.0, 0)
        .await?;

    player.set_gamemode(GameMode::Survival)?;
    let log = BlockPos::new(3, 1, 2);
    test.set_block_default(&log, &Block::OAK_LOG).await?;
    player.set_held_item(Hand::Right, ItemStack::new(1, &Item::IRON_AXE))?;
    player.use_block(&test.absolute_pos(&log), Hand::Right)?;
    test.assert_block_present(&log, &Block::STRIPPED_OAK_LOG)
        .await?;
    test.assert_true(
        player.held_item(Hand::Right).get_damage() == 1,
        "Stripping a log did not wear down the held axe",
    )?;

    let support = BlockPos::new(2, 3, 2);
    test.set_block_default(&support, &Block::STONE).await?;
    player.set_held_item(Hand::Left, ItemStack::new(2, &Item::GOLD_BLOCK))?;
    let support = test.absolute_pos(&support);
    player.use_block(&support, Hand::Left)?;
    // The hit face is world north regardless of the test's rotation.
    test.assert_true(
        server_world(&test)?.get_block(&support.north()) == &Block::GOLD_BLOCK,
        "Block use did not place the held block on the north face",
    )?;
    test.assert_true(
        player.held_item(Hand::Left).item_count == 1,
        "Placing a block did not consume one item from the offhand",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_shulker_box_open_blocked(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let shulker = BlockPos::new(3, 1, 2);
    let above = shulker.up();
    test.set_block_default(&shulker, &Block::SHULKER_BOX)
        .await?;
    test.set_block_default(&above, &Block::STONE).await?;

    let player = test
        .spawn_simulated_player(
            "ShulkerTester",
            Vector3::new(1.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    let world = server_world(&test)?;
    let real_player = world.get_player_by_id(player.entity_id()).ok_or_else(|| {
        pumpkin_gametest::GameTestError::World("Simulated player was not spawned".to_string())
    })?;
    let absolute_shulker = test.absolute_pos(&shulker);

    player.use_block(&absolute_shulker, Hand::Right)?;
    test.assert_true(
        real_player.open_container_pos.load() != Some(absolute_shulker),
        "Player opened a shulker box with a solid block above it",
    )?;

    test.set_block_default(&above, &Block::AIR).await?;
    player.use_block(&absolute_shulker, Hand::Right)?;
    test.assert_true(
        real_player.open_container_pos.load() == Some(absolute_shulker),
        "Player could not open a shulker box with clear space above it",
    )?;
    let top = absolute_shulker.up().to_f64();
    real_player.get_entity().set_pos(top);
    test.succeed_when(move |test| {
        let real_player = real_player.clone();
        async move {
            test.assert_true(
                real_player.get_entity().pos.load().y > top.y + 0.5,
                "Opening the shulker box did not lift the player",
            )?;
            real_player.close_handled_screen();
            Ok(())
        }
    })?;
    Ok(())
}

pub(super) async fn test_mining_snow_layers_drops_loot(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let snow = BlockPos::new(2, 1, 2);
    let miner = test
        .spawn_simulated_player("SnowMiner", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    miner.set_permission_level(PermissionLvl::Four)?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(miner.entity_id())
        .ok_or_else(|| test.fail("Snow miner is missing"))?;
    let position = test.absolute_pos(&snow);

    let shovel = ItemStack::new(1, &Item::IRON_SHOVEL);
    miner.set_held_item(Hand::Right, shovel.clone())?;
    test.set_block_default(&snow, &Block::SNOW).await?;
    test.assert_true(player.break_block(&world, &position), "Snow mining failed")?;
    test.assert_item_entity_count("minecraft:snowball", &snow, 1.0, 1)
        .await?;

    let mut silk = shovel;
    silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
    miner.set_held_item(Hand::Right, silk)?;
    test.set_block_default(&snow, &Block::SNOW).await?;
    test.assert_true(
        player.break_block(&world, &position),
        "Silk Touch snow mining failed",
    )?;
    test.assert_item_entity_count("minecraft:snow", &snow, 1.0, 1)
        .await?;
    test.assert_item_entity_count("minecraft:snowball", &snow, 1.0, 1)
        .await?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_mining_infested_stone_releases_silverfish(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    let stone = BlockPos::new(2, 1, 2);
    test.execute_command(&stone, "fill ~-2 ~-1 ~-2 ~2 ~2 ~2 oak_planks hollow")
        .await?;
    let miner = test
        .spawn_simulated_player("Miner", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    miner.set_permission_level(PermissionLvl::Four)?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(miner.entity_id())
        .ok_or_else(|| test.fail("Miner is missing"))?;
    let position = test.absolute_pos(&stone);

    let pickaxe = ItemStack::new(1, &Item::IRON_PICKAXE);
    let mut silk = pickaxe.clone();
    silk.add_enchantment(&Enchantment::SILK_TOUCH, 1);
    miner.set_held_item(Hand::Right, silk)?;
    test.set_block_default(&stone, &Block::INFESTED_STONE)
        .await?;
    test.assert_true(
        player.break_block(&world, &position),
        "Silk Touch mining failed",
    )?;
    test.assert_entity_not_present("minecraft:silverfish")
        .await?;

    miner.set_held_item(Hand::Right, pickaxe)?;
    test.set_block_default(&stone, &Block::INFESTED_STONE)
        .await?;
    test.assert_true(player.break_block(&world, &position), "Mining failed")?;
    let released = world.get_entities_of_type_at_box(&BoundingBox::from_block(&position), |kind| {
        kind == &EntityType::SILVERFISH
    });
    let [silverfish] = released.as_slice() else {
        return Err(test.fail_at(&stone, "Expected exactly one silverfish at the mined block"));
    };
    let id = silverfish.get_entity().entity_id;
    let initial_health = player.living_entity.health.load();
    test.succeed_when(move |test| {
        let player = player.clone();
        async move {
            test.assert_true(
                player.living_entity.health.load() < initial_health
                    && player.living_entity.get_last_hurt_by_mob_id() == Some(id),
                "Expected the miner to take damage and remember the released silverfish as its attacker",
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_sleep_skips_daytime_thunderstorm(
    test: GameTestContext,
) -> GameTestResult<()> {
    let (head, _) = place_test_bed(&test).await?;

    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player("Sleeper", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;

    // Thunder darkens the sky gradually, even when the test starts with thunder enabled.
    test.start_sequence()
        .then_wait_until({
            let world = world.clone();
            move |test| {
                let world = world.clone();
                async move { test.assert_true(world.is_dark_outside(), "Sky is still bright") }
            }
        })
        .then_execute(move |_| {
            let player = player.clone();
            async move {
                player.sleep(head);
                Ok(())
            }
        })
        .then_wait_until(move |test| {
            let world = world.clone();
            async move {
                let day = world
                    .level_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .query_day();
                test.assert_true(day >= 1, "Sleeping did not skip to the next day")
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_sleeper_wakes_at_daytime(test: GameTestContext) -> GameTestResult<()> {
    let (head, _) = place_test_bed(&test).await?;
    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player(
            "DaySleeper",
            Vector3::new(1.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| test.fail("Simulated player is missing"))?;
    player.sleep(head);

    test.start_sequence()
        .then_execute_after(1, {
            let player = player.clone();
            move |test| {
                let (player, world) = (player.clone(), world.clone());
                async move {
                    test.assert_true(player.is_sleeping(), "Player woke before daytime")?;
                    world.set_time_of_day(6000);
                    Ok(())
                }
            }
        })
        .then_wait_until(move |test| {
            let player = player.clone();
            async move {
                test.assert_false(player.is_sleeping(), "Player is still sleeping in daylight")
            }
        })
        .then_succeed();
    Ok(())
}

/// Builds a floor with a red bed whose head is at (2, 1, 2), facing along the rotated layout,
/// and returns the absolute head and foot positions.
async fn place_test_bed(test: &GameTestContext) -> GameTestResult<(BlockPos, BlockPos)> {
    use pumpkin_data::block_properties::{BedPart, HorizontalFacing, WhiteBedLikeProperties};

    test.set_dimensions(5, 3, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let head_relative = BlockPos::new(2, 1, 2);
    let foot_relative = BlockPos::new(2, 1, 3);
    let head = test.absolute_pos(&head_relative);
    let foot = test.absolute_pos(&foot_relative);
    // Function tests place states unrotated, so face the bed along the rotated layout.
    let facing = match (head.0.x - foot.0.x, head.0.z - foot.0.z) {
        (0, -1) => HorizontalFacing::North,
        (0, 1) => HorizontalFacing::South,
        (1, 0) => HorizontalFacing::East,
        _ => HorizontalFacing::West,
    };
    let mut bed = WhiteBedLikeProperties::default(&Block::RED_BED);
    bed.facing = facing;
    bed.part = BedPart::Foot;
    test.set_block(&foot_relative, bed.to_state_id(&Block::RED_BED))
        .await?;
    bed.part = BedPart::Head;
    test.set_block(&head_relative, bed.to_state_id(&Block::RED_BED))
        .await?;
    Ok((head, foot))
}

pub(super) async fn test_wake_up_stands_beside_bed(test: GameTestContext) -> GameTestResult<()> {
    let (head, foot) = place_test_bed(&test).await?;

    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player("Waker", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    player.sleep(head);
    player.stop_sleep_in_bed(false, true);

    let position = player.position();
    let block_pos = BlockPos::floored_v(position);
    test.assert_true(!player.is_sleeping(), "Player is still sleeping")?;
    test.assert_true(
        block_pos != head && block_pos != foot,
        format!("Player woke up inside the bed at {position:?}"),
    )?;
    test.assert_true(
        (position.y - f64::from(head.0.y)).abs() < 1.0E-6,
        format!("Player did not stand on the floor beside the bed at {position:?}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_sleeping_spectator_wakes_up(test: GameTestContext) -> GameTestResult<()> {
    let (head, _) = place_test_bed(&test).await?;
    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player("Spectator", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    player.sleep(head);
    player.set_gamemode(GameMode::Spectator);

    test.succeed_when(move |test| {
        let player = player.clone();
        async move { test.assert_true(!player.is_sleeping(), "Spectator is still sleeping") }
    })
}

pub(super) async fn test_sleeper_wakes_when_bed_is_removed(
    test: GameTestContext,
) -> GameTestResult<()> {
    let (head, _) = place_test_bed(&test).await?;
    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player(
            "BedRemoved",
            Vector3::new(1.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    player.sleep(head);
    test.set_air(&BlockPos::new(2, 1, 2)).await?;

    test.succeed_when(move |test| {
        let player = player.clone();
        async move {
            test.assert_true(
                !player.is_sleeping(),
                "Player is still sleeping without a bed",
            )
        }
    })
}

pub(super) async fn test_sleeper_wakes_when_hurt(test: GameTestContext) -> GameTestResult<()> {
    let (head, _) = place_test_bed(&test).await?;
    let world = server_world(&test)?;
    let simulated_player = test
        .spawn_simulated_player("Hurt", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    let player = world
        .get_player_by_id(simulated_player.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    player.sleep(head);
    test.assert_true(player.damage_generic(1.0), "Player was not damaged")?;
    test.assert_true(
        !player.is_sleeping(),
        "Player is still sleeping after being hurt",
    )?;
    test.succeed();
    Ok(())
}

fn painting_with_variant(variant: &'static str) -> ItemStack {
    let mut stack = ItemStack::new(1, &Item::PAINTING);
    stack.patch.push((
        DataComponent::PaintingVariant,
        Some(
            PaintingVariantImpl {
                value: Cow::Borrowed(variant),
            }
            .to_dyn(),
        ),
    ));
    stack
}

pub(super) async fn test_painting_placement_uses_item_variant(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(13, 6, 13).await?;
    test.build_floor(13, 13, &Block::STONE).await?;
    let world = server_world(&test)?;
    let center = test.absolute_pos(&BlockPos::new(6, 2, 6));
    let stone = Block::STONE.default_state.id;
    for dx in -2..=1 {
        for dy in -1..=2 {
            world.set_block_state(
                &center.offset(Vector3::new(dx, dy, 0)),
                stone,
                BlockFlags::NOTIFY_ALL,
            );
        }
    }
    let too_small = center.offset(Vector3::new(5, 0, 0));
    let unresolved = center.offset(Vector3::new(-5, 0, 0));
    world.set_block_state(&too_small, stone, BlockFlags::NOTIFY_ALL);
    world.set_block_state(&unresolved, stone, BlockFlags::NOTIFY_ALL);

    let paintings = || {
        let center = center.to_f64();
        world
            .get_entities_at_box(&BoundingBox::new(
                center.add(&Vector3::new(-7.0, -2.0, -7.0)),
                center.add(&Vector3::new(7.0, 5.0, 7.0)),
            ))
            .into_iter()
            .filter(|entity| entity.get_entity().entity_type == &EntityType::PAINTING)
            .collect::<Vec<_>>()
    };

    let player = test
        .spawn_simulated_player(
            "PaintingTester",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;

    player.set_held_item(Hand::Right, painting_with_variant("minecraft:kebab"))?;
    player.use_block(&center, Hand::Right)?;
    let placed = paintings();
    test.assert_true(
        placed.len() == 1,
        format!(
            "Expected one painting on the 4x4 wall, found {}",
            placed.len()
        ),
    )?;
    let painting = placed[0]
        .cast_any()
        .downcast_ref::<PaintingEntity>()
        .ok_or_else(|| GameTestError::World("Placed entity is not a painting".to_string()))?;
    test.assert_true(
        painting.variant() == PaintingVariant::Kebab,
        "Placed painting did not take the item's variant",
    )?;
    let pos = painting.entity.pos.load();
    let expected = Vector3::new(
        f64::from(center.0.x) + 0.5,
        f64::from(center.0.y) + 0.5,
        f64::from(center.0.z) - 0.031_25,
    );
    test.assert_true(
        (pos.x - expected.x).abs() < 1e-6
            && (pos.y - expected.y).abs() < 1e-6
            && (pos.z - expected.z).abs() < 1e-6,
        format!("1x1 painting was not centred on its wall block: {pos:?}, expected {expected:?}"),
    )?;

    player.set_held_item(Hand::Right, painting_with_variant("minecraft:pointer"))?;
    player.use_block(&too_small, Hand::Right)?;
    test.assert_true(
        paintings().len() == 1,
        "A 4x4 painting was placed on a single support block",
    )?;

    player.set_held_item(Hand::Right, painting_with_variant("pumpkin:missing"))?;
    player.use_block(&unresolved, Hand::Right)?;
    test.assert_true(
        paintings().len() == 1,
        "A painting was placed for an unresolved variant",
    )?;
    test.assert_true(
        player.held_item(Hand::Right).item_count == 1,
        "An unresolved painting variant consumed the item",
    )?;
    test.succeed();
    Ok(())
}
