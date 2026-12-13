use pumpkin_data::{Block, entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};

use crate::{
    entity::{Entity, EntityBase, ageable::AgeableMob, mob::hoglin::HoglinEntity},
    server::server_test_manager::server_world,
};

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

pub(super) async fn test_hoglin_breeding(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 7).await?;
    test.build_floor(7, 7, &Block::CRIMSON_NYLIUM).await?;

    let feeder = test
        .spawn_simulated_player(
            "HoglinBreeder",
            Vector3::new(1.5, 1.0, 3.5),
            GameMode::Survival,
        )
        .await?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_name(feeder.name())
        .ok_or_else(|| GameTestError::World("Simulated player not in world".to_string()))?;
    let far_pos = test.absolute_vec(Vector3::new(
        1.5,
        f64::from(EntityType::HOGLIN.category.despawn_distance) + 2.0,
        3.5,
    ));
    let wild = HoglinEntity::new(Entity::new(world.clone(), far_pos, &EntityType::HOGLIN));
    wild.mob_entity.check_despawn(wild.as_ref());
    test.assert_true(
        wild.get_entity().is_removed(),
        "A wild hoglin did not despawn",
    )?;

    let fed = HoglinEntity::new(Entity::new(world.clone(), far_pos, &EntityType::HOGLIN));
    let mut food = ItemStack::new(1, &Item::CRIMSON_FUNGUS);
    test.assert_true(
        EntityBase::interact(fed.as_ref(), &player, &mut food) && food.is_empty(),
        "A hoglin did not eat crimson fungus",
    )?;
    fed.mob_entity.check_despawn(fed.as_ref());
    test.assert_true(!fed.get_entity().is_removed(), "A fed hoglin despawned")?;

    let parents = [3.0, 4.75].map(|x| {
        HoglinEntity::new(Entity::new(
            world.clone(),
            test.absolute_vec(Vector3::new(x, 1.0, 3.5)),
            &EntityType::HOGLIN,
        ))
    });
    let parent_ids = parents
        .each_ref()
        .map(|parent| parent.get_entity().entity_id);
    let mut wrong_food = ItemStack::new(1, &Item::WARPED_FUNGUS);
    test.assert_true(
        !EntityBase::interact(parents[0].as_ref(), &player, &mut wrong_food)
            && !wrong_food.is_empty(),
        "A hoglin accepted warped fungus as food",
    )?;
    for parent in &parents {
        test.assert_true(world.spawn_entity(parent.clone()), "Could not spawn hoglin")?;
        let mut food = ItemStack::new(1, &Item::CRIMSON_FUNGUS);
        test.assert_true(
            EntityBase::interact(parent.as_ref(), &player, &mut food) && food.is_empty(),
            "An adult hoglin did not eat crimson fungus",
        )?;
    }

    let (min, max) = test.absolute_bounds();
    let bounds = BoundingBox::new(min, max);
    test.start_sequence()
        .then_wait_until(move |test| {
            let world = world.clone();
            let player = player.clone();
            async move {
                let baby = world
                    .get_entities_at_box(&bounds)
                    .into_iter()
                    .find(|entity| {
                        entity.get_entity().entity_type == &EntityType::HOGLIN
                            && !parent_ids.contains(&entity.get_entity().entity_id)
                    });
                let Some(baby) = baby
                    .as_deref()
                    .and_then(|entity| entity.cast_any().downcast_ref::<HoglinEntity>())
                else {
                    return test.assert_true(false, "Hoglins have not bred yet");
                };
                let age = baby.get_age();
                test.assert_true(age < 0, "Newborn hoglin was not a baby")?;
                let mut food = ItemStack::new(1, &Item::CRIMSON_FUNGUS);
                test.assert_true(
                    EntityBase::interact(baby, &player, &mut food)
                        && food.is_empty()
                        && baby.get_age() > age,
                    "Crimson fungus did not age the baby hoglin",
                )
            }
        })
        .then_succeed();

    Ok(())
}
