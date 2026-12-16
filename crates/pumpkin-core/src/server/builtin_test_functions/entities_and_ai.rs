use pumpkin_data::{
    Block,
    block_properties::{DispenserLikeProperties, Facing},
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};
use uuid::Uuid;

pub(super) async fn test_boats_pick_up_nearby_mobs(helper: GameTestContext) -> GameTestResult<()> {
    helper.set_dimensions(5, 4, 8).await?;
    helper.build_floor(5, 8, &Block::STONE).await?;
    for (boat, z) in [
        ("minecraft:oak_boat", 1.5),
        ("minecraft:oak_chest_boat", 5.5),
    ] {
        helper.spawn_entity(boat, Vector3::new(1.5, 1.0, z)).await?;
        for _ in 0..3 {
            helper
                .spawn_entity("minecraft:pig", Vector3::new(2.7, 1.0, z))
                .await?;
        }
    }

    helper.succeed_when(move |helper| async move {
        for (boat, z, expected) in [("oak_boat", 1, 2), ("oak_chest_boat", 5, 1)] {
            let passengers = helper
                .execute_command(
                    &BlockPos::new(1, 1, z),
                    &format!(
                        "execute as @e[type=minecraft:{boat},distance=..2] on passengers if entity @s[type=minecraft:pig]"
                    ),
                )
                .await?;
            helper.assert_true(
                passengers == expected,
                format!("Expected {expected} pigs riding {boat}, found {passengers}"),
            )?;
        }
        Ok(())
    })?;
    Ok(())
}

pub(super) async fn test_boats_reject_submerged_mob_pickup(
    helper: GameTestContext,
) -> GameTestResult<()> {
    helper.set_dimensions(5, 4, 8).await?;
    helper.build_floor(5, 8, &Block::STONE).await?;
    for x in 0..5 {
        for z in 0..8 {
            let block = if (1..=3).contains(&x) && (1..=6).contains(&z) {
                &Block::WATER
            } else {
                &Block::STONE
            };
            helper
                .set_block_default(&BlockPos::new(x, 1, z), block)
                .await?;
        }
    }
    for x in 1..=3 {
        for z in 1..=3 {
            helper
                .set_block_default(&BlockPos::new(x, 2, z), &Block::STONE)
                .await?;
        }
    }
    for z in [2, 5] {
        let seat = BlockPos::new(2, 1, z);
        // The boat's eyes exactly touch the ceiling's block boundary.
        helper
            .execute_command(
                &seat,
                "summon minecraft:oak_boat ~ ~0.4375 ~ {NoGravity:1b}",
            )
            .await?;
        let pig = helper.absolute_vec(Vector3::new(3.55, 1.4375, f64::from(z) + 0.5));
        helper
            .execute_command(
                &seat,
                &format!(
                    "summon minecraft:pig {} {} {} {{Age:-24000,NoAI:1b,NoGravity:1b}}",
                    pig.x, pig.y, pig.z
                ),
            )
            .await?;
    }

    helper
        .start_sequence()
        .then_idle(5)
        .then_execute(move |helper| async move {
            let ceiling = BlockPos::new(2, 1, 2);
            let valid = helper
                .execute_command(
                    &ceiling,
                    "execute if block ~ ~ ~ minecraft:water[level=0] if block ~ ~1 ~ minecraft:stone",
                )
                .await?;
            helper.assert_true(valid == 1, "Expected source water below a solid ceiling")?;
            for (z, expected) in [(2, 0), (5, 1)] {
                let passengers = helper
                    .execute_command(
                        &BlockPos::new(2, 1, z),
                        "execute as @e[type=minecraft:oak_boat,distance=..1] on passengers if entity @s[type=minecraft:pig]",
                    )
                    .await?;
                helper.assert_true(
                    passengers == expected,
                    format!("Expected {expected} pigs riding boat at z={z}, found {passengers}"),
                )?;
            }
            for x in 1..=3 {
                for z in 1..=3 {
                    helper.set_air(&BlockPos::new(x, 2, z)).await?;
                }
            }
            Ok(())
        })
        .then_idle(1)
        .then_execute(move |helper| async move {
            let passengers = helper
                .execute_command(
                    &BlockPos::new(2, 1, 2),
                    "execute as @e[type=minecraft:oak_boat,distance=..1] on passengers if entity @s[type=minecraft:pig]",
                )
                .await?;
            helper.assert_true(passengers == 1, "Pig must board after removing the ceiling")
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_riding_shulker_keeps_attach_face(
    helper: GameTestContext,
) -> GameTestResult<()> {
    helper.set_dimensions(5, 5, 5).await?;
    let seat = BlockPos::new(1, 2, 2);
    let wall = BlockPos::new(2, 2, 2);
    let offset = helper.absolute_pos(&wall).0 - helper.absolute_pos(&seat).0;
    let face = match (offset.x, offset.z) {
        (0, -1) => 2,
        (0, 1) => 3,
        (-1, 0) => 4,
        (1, 0) => 5,
        _ => return helper.assert_true(false, "Expected a horizontal support wall"),
    };
    helper.set_block_default(&wall, &Block::STONE).await?;
    helper
        .execute_command(
            &seat,
            &format!(
                "summon minecraft:oak_boat ~ ~ ~ {{Passengers:[{{id:\"minecraft:shulker\",AttachFace:{face}b}}]}}",
            ),
        )
        .await?;
    assert_riding_shulker_attaches_down(
        &helper,
        &seat,
        "Loaded shulker passenger must attach down",
    )
    .await?;
    helper
        .execute_command(
            &seat,
            "ride @e[type=minecraft:shulker,distance=..3,limit=1] dismount",
        )
        .await?;
    helper
        .execute_command(&seat, "tp @e[type=minecraft:shulker,distance=..3] ~ ~ ~")
        .await?;
    helper
        .execute_command(
            &seat,
            &format!("data merge entity @e[type=minecraft:shulker,distance=..3,limit=1] {{AttachFace:{face}b}}"),
        )
        .await?;
    assert_shulker_support_face(
        &helper,
        &seat,
        face,
        "Shulker must initially attach to the support wall",
    )
    .await?;
    helper
        .execute_command(
            &seat,
            "ride @e[type=minecraft:shulker,distance=..3,limit=1] mount @e[type=minecraft:oak_boat,distance=..3,limit=1]",
        )
        .await?;

    assert_riding_shulker_attaches_down(
        &helper,
        &seat,
        "Shulker must attach down during /ride mount",
    )
    .await?;

    helper
        .start_sequence()
        .then_idle(5)
        .then_execute(move |helper| async move {
            assert_riding_shulker_attaches_down(
                &helper,
                &seat,
                "Riding shulker must remain attached down",
            )
            .await?;
            helper
                .execute_command(
                    &seat,
                    "ride @e[type=minecraft:shulker,distance=..3,limit=1] dismount",
                )
                .await?;
            helper
                .execute_command(&seat, "kill @e[type=minecraft:oak_boat,distance=..3]")
                .await?;
            // Return the shulker to the wall to check that it can attach again after riding.
            helper
                .execute_command(&seat, "tp @e[type=minecraft:shulker,distance=..3] ~ ~ ~")
                .await?;
            Ok(())
        })
        .then_idle(1)
        .then_execute(move |helper| async move {
            assert_shulker_support_face(
                &helper,
                &seat,
                face,
                "Dismounted shulker must reattach after teleporting beside the wall",
            )
            .await
        })
        .then_succeed();
    Ok(())
}

async fn assert_shulker_support_face(
    helper: &GameTestContext,
    seat: &BlockPos,
    face: u8,
    message: &str,
) -> GameTestResult<()> {
    let attached = helper
        .execute_command(
            seat,
            &format!("execute if entity @e[type=minecraft:shulker,distance=..3,nbt={{AttachFace:{face}b}}]"),
        )
        .await?;
    helper.assert_true(attached == 1, message)
}

async fn assert_riding_shulker_attaches_down(
    helper: &GameTestContext,
    seat: &BlockPos,
    message: &str,
) -> GameTestResult<()> {
    let passengers = helper
        .execute_command(
            seat,
            "execute as @e[type=minecraft:oak_boat,distance=..3] on passengers if entity @s[type=minecraft:shulker,nbt={AttachFace:0b}]",
        )
        .await?;
    helper.assert_true(passengers == 1, message)
}

pub(super) async fn test_item_entities_merge(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(4, 4, &Block::STONE).await?;

    for x in 0..4 {
        for z in 0..4 {
            if x == 0 || x == 3 || z == 0 || z == 3 {
                test.set_block_default(&BlockPos::new(x, 1, z), &Block::STONE)
                    .await?;
            }
        }
    }

    test.spawn_item_at("minecraft:diamond", 10, Vector3::new(1.5, 1.1, 1.5))
        .await?;
    test.spawn_item_at("minecraft:diamond", 15, Vector3::new(1.5, 1.1, 1.5))
        .await?;

    let center = BlockPos::new(1, 1, 1);
    test.succeed_when(move |test| async move {
        test.assert_entities_present("minecraft:item", 1).await?;
        test.assert_item_entity_count("minecraft:diamond", &center, 2.0, 25)
            .await
    })?;
    Ok(())
}

pub(super) async fn test_zombie_pathfinds_to_villager(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 8).await?;
    test.build_floor(5, 8, &Block::STONE).await?;

    for x in 0..5 {
        for z in 0..8 {
            if x == 0 || x == 4 || z == 0 || z == 7 {
                test.set_block_default(&BlockPos::new(x, 1, z), &Block::STONE)
                    .await?;
                test.set_block_default(&BlockPos::new(x, 2, z), &Block::STONE)
                    .await?;
            }
        }
    }

    test.spawn_entity("minecraft:villager", Vector3::new(2.5, 1.0, 6.0))
        .await?;
    test.spawn_entity("minecraft:husk", Vector3::new(2.5, 1.0, 1.5))
        .await?;

    test.succeed_when(move |test| async move {
        test.assert_entity_present_in_box(
            "minecraft:husk",
            BlockPos::new(1, 1, 4),
            BlockPos::new(4, 3, 7),
        )
        .await
    })?;
    Ok(())
}

pub(super) async fn test_creaking_accepts_protected_hits(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(4, 4, 4).await?;
    test.build_floor(4, 4, &Block::STONE).await?;
    let heart = BlockPos::new(0, 1, 0);
    let target = Uuid::new_v4();
    let mut heart_nbt = NbtCompound::new();
    heart_nbt.put_string("id", "minecraft:creaking_heart".to_owned());
    heart_nbt.put_uuid("creaking", target);
    test.set_block_with_nbt(&heart, Block::CREAKING_HEART.default_state.id, &heart_nbt)
        .await?;

    let mut creaking_nbt = NbtCompound::new();
    creaking_nbt.put_uuid("UUID", target);
    creaking_nbt.put_bool("PersistenceRequired", true);
    creaking_nbt.put_bool("Invulnerable", true);
    let home = test.absolute_pos(&heart);
    creaking_nbt.put(
        "home_pos",
        crate::entity::ai::brain::memory::codec::block_pos_to_tag(home),
    );
    let position = BlockPos::new(1, 1, 1);
    test.execute_command(
        &position,
        &format!("summon minecraft:creaking ~ ~ ~ {creaking_nbt}"),
    )
    .await?;
    test.execute_command(&position, "summon minecraft:cow ~1 ~ ~ {NoAI:1b}")
        .await?;
    let health = format!("data get entity {target} Health");
    test.assert_true(
        test.execute_command(&position, &health).await? == 1,
        "expected a living protected creaking with one health",
    )?;

    let hit = format!(
        "damage {target} 1 minecraft:mob_attack by @e[type=minecraft:cow,distance=..2,sort=nearest,limit=1]"
    );
    test.assert_true(
        test.execute_command(&position, &hit).await.is_err(),
        "an explicitly invulnerable creaking must reject a living attack",
    )?;
    test.execute_command(
        &position,
        &format!("data merge entity {target} {{Invulnerable:0b}}"),
    )
    .await?;
    test.assert_true(
        test.execute_command(&position, &format!("damage {target} 1 minecraft:generic"))
            .await
            .is_err(),
        "a protected creaking must reject damage without a direct attacker or player credit",
    )?;
    test.execute_command(&position, &hit).await?;
    test.assert_true(
        test.execute_command(&position, &health).await? == 1,
        "a protected creaking must accept a living attack without losing health",
    )?;
    test.assert_true(
        test.execute_command(&position, &hit).await.is_err(),
        "the accepted attack must start the protection cooldown",
    )?;
    let creaking = crate::server::server_test_manager::server_world(&test)?
        .get_entity_by_uuid(target)
        .ok_or_else(|| {
            pumpkin_gametest::GameTestError::World("Missing protected Creaking".into())
        })?;
    test.execute_command(
        &position,
        &format!("damage {target} 1 minecraft:generic_kill"),
    )
    .await?;
    test.assert_true(
        creaking
            .get_living_entity()
            .is_some_and(crate::entity::living::LivingEntity::is_dead_or_dying),
        "generic_kill must kill the protected creaking",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_villager_stays_when_player_is_far(
    test: GameTestContext,
) -> GameTestResult<()> {
    assert_stays_when_player_is_far(test, "minecraft:villager").await
}

pub(super) async fn test_wandering_trader_stays_when_player_is_far(
    test: GameTestContext,
) -> GameTestResult<()> {
    assert_stays_when_player_is_far(test, "minecraft:wandering_trader").await
}

async fn assert_stays_when_player_is_far(
    test: GameTestContext,
    entity: &'static str,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    test.execute_command(
        &BlockPos::new(2, 1, 2),
        &format!("summon {entity} ~ ~ ~ {{NoAI:1b}}"),
    )
    .await?;
    test.spawn_simulated_player(
        "FarPlayer",
        Vector3::new(142.5, 1.0, 2.5),
        GameMode::Survival,
    )
    .await?;

    test.start_sequence()
        .then_idle(10)
        .then_execute(move |test| async move { test.assert_entity_present(entity).await })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_wither_summoning(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 6, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let base = BlockPos::new(2, 1, 2);
    test.set_block_default(&base, &Block::SOUL_SOIL).await?;
    for x in 1..=3 {
        test.set_block_default(&BlockPos::new(x, 2, 2), &Block::SOUL_SAND)
            .await?;
    }
    for x in 1..=2 {
        test.set_block_default(&BlockPos::new(x, 3, 2), &Block::WITHER_SKELETON_SKULL)
            .await?;
    }
    let dispenser = BlockPos::new(3, 4, 2);
    let mut props = DispenserLikeProperties::default(&Block::DISPENSER);
    props.facing = Facing::Down;
    test.set_block(&dispenser, props.to_state_id(&Block::DISPENSER))
        .await?;
    test.set_container_item(&dispenser, 0, "minecraft:wither_skeleton_skull", 1)
        .await?;
    test.set_block_default(&BlockPos::new(3, 5, 2), &Block::REDSTONE_BLOCK)
        .await?;
    test.start_sequence()
        .then_idle(5)
        .then_execute(move |test| async move {
            test.assert_entities_present("minecraft:wither", 1).await?;
            test.assert_block_present(&base, &Block::AIR).await?;
            for x in 1..=3 {
                for y in 2..=3 {
                    test.assert_block_present(&BlockPos::new(x, y, 2), &Block::AIR)
                        .await?;
                }
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}
