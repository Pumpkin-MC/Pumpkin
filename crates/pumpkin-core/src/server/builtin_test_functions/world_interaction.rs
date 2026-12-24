use pumpkin_data::{
    Block, Enchantment, block_properties::OakTrapdoorLikeProperties, entity::EntityType,
    item::Item, item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, Hand, PermissionLvl,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

use crate::entity::EntityBase;
use crate::server::server_test_manager::server_world;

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

pub(super) async fn test_shears_wear_on_instant_breaks(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let target = BlockPos::new(2, 1, 2);
    let miner = test
        .spawn_simulated_player("Shearer", Vector3::new(1.5, 1.0, 2.5), GameMode::Survival)
        .await?;
    miner.set_permission_level(PermissionLvl::Four)?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(miner.entity_id())
        .ok_or_else(|| test.fail("Shearer is missing"))?;
    let position = test.absolute_pos(&target);

    for (gamemode, tool, block, expected_damage) in [
        (GameMode::Survival, &Item::SHEARS, &Block::TRIPWIRE, 1),
        (GameMode::Survival, &Item::SHEARS, &Block::FIRE, 0),
        (GameMode::Survival, &Item::IRON_PICKAXE, &Block::TRIPWIRE, 0),
        (GameMode::Creative, &Item::SHEARS, &Block::TRIPWIRE, 0),
    ] {
        miner.set_gamemode(gamemode)?;
        miner.set_held_item(Hand::Right, ItemStack::new(1, tool))?;
        test.set_block_default(&target, block).await?;
        let broken =
            player.break_block(&world, &position) && world.get_block_state(&position).is_air();
        let damage = miner.held_item(Hand::Right).get_damage();
        test.assert_true(
            broken && damage == expected_damage,
            format!(
                "Breaking {} with {} in {gamemode:?}: broken={broken}, damage={damage} (expected {expected_damage})",
                block.name, tool.registry_key
            ),
        )?;
    }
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

pub(super) async fn test_beacon_payment(test: GameTestContext) -> GameTestResult<()> {
    use pumpkin_inventory::{
        beacon_screen_handler::BeaconScreenHandler, screen_handler::ScreenHandler,
    };

    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::IRON_BLOCK).await?;
    let pos = BlockPos::new(2, 1, 2);
    test.set_block_default(&pos, &Block::BEACON).await?;
    test.set_block_default(&pos.up(), &Block::RED_STAINED_GLASS)
        .await?;
    let simulated = test
        .spawn_simulated_player(
            "BeaconTester",
            Vector3::new(1.5, 1., 2.5),
            GameMode::Survival,
        )
        .await?;
    let player = server_world(&test)?
        .get_player_by_id(simulated.entity_id())
        .ok_or_else(|| GameTestError::World("Missing beacon tester".into()))?;
    simulated.use_block(&test.absolute_pos(&pos), Hand::Right)?;
    simulated.set_held_item(Hand::Right, ItemStack::new(1, &Item::EMERALD))?;
    test.start_sequence()
        .then_idle(85)
        .then_execute(move |test| {
            let player = player.clone();
            let simulated = simulated.clone();
            async move {
                let inserted = {
                    let screen = player
                        .current_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    let mut handler = screen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let menu = handler
                        .as_any_mut()
                        .downcast_mut::<BeaconScreenHandler>()
                        .ok_or_else(|| {
                            GameTestError::World("Beacon menu did not stay open".into())
                        })?;
                    test.assert_true(
                        menu.get_behaviour().tracked_property_values[0] == 1,
                        "Open beacon did not receive pyramid level",
                    )?;
                    menu.quick_move(player.as_ref(), 28);
                    test.assert_true(
                        !menu.update_effects(player.as_ref(), Some(0), Some(0)),
                        "Level one beacon accepted Speed II",
                    )?;
                    test.assert_true(
                        menu.update_effects(player.as_ref(), Some(0), None),
                        "Beacon rejected Speed after an invalid selection",
                    )?;
                    test.assert_true(
                        !menu.get_behaviour().slots[0].has_stack()
                            && menu.get_behaviour().tracked_property_values[1] == 1,
                        "Speed did not consume and sync the payment",
                    )?;
                    simulated.set_held_item(Hand::Right, ItemStack::new(1, &Item::DIAMOND))?;
                    !menu.quick_move(player.as_ref(), 28).is_empty()
                };
                test.assert_true(inserted, "Second payment did not enter the beacon")?;
                test.set_block_default(&pos, &Block::AIR).await
            }
        })
        .then_idle(2)
        .then_execute(move |test| async move {
            test.assert_item_entity_count("minecraft:diamond", &pos, 3., 1)
                .await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_spawner_egg_and_mining(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let pos = BlockPos::new(2, 1, 2);
    let absolute = test.absolute_pos(&pos);
    let miner = test
        .spawn_simulated_player(
            "SpawnerMiner",
            Vector3::new(1.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    miner.set_permission_level(PermissionLvl::Four)?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(miner.entity_id())
        .ok_or_else(|| test.fail("Missing miner"))?;

    test.set_block_default(&pos, &Block::SPAWNER).await?;
    miner.set_held_item(Hand::Right, ItemStack::new(2, &Item::PIG_SPAWN_EGG))?;
    miner.use_block(&absolute, Hand::Right)?;
    let nbt = world
        .get_block_entity_nbt(&absolute)
        .ok_or_else(|| test.fail("Missing spawner"))?;
    test.assert_true(
        nbt.get_compound("SpawnData")
            .and_then(|data| data.get_compound("entity"))
            .and_then(|tag| tag.get_string("id"))
            == Some("minecraft:pig")
            && miner.held_item(Hand::Right).item_count == 1,
        "Using an egg should change the spawner and consume one egg",
    )?;
    test.assert_true(
        player.break_block(&world, &absolute),
        "Mining without a pickaxe failed",
    )?;
    test.assert_entity_not_present("minecraft:experience_orb")
        .await?;

    test.set_block_default(&pos, &Block::SPAWNER).await?;
    let mut pickaxe = ItemStack::new(1, &Item::IRON_PICKAXE);
    pickaxe.add_enchantment(&Enchantment::SILK_TOUCH, 1);
    miner.set_held_item(Hand::Right, pickaxe)?;
    test.assert_true(
        player.break_block(&world, &absolute),
        "Silk Touch mining failed",
    )?;
    test.assert_entity_present("minecraft:experience_orb")
        .await?;
    test.assert_item_entity_count("minecraft:spawner", &pos, 1.0, 0)
        .await?;
    test.succeed();
    Ok(())
}
