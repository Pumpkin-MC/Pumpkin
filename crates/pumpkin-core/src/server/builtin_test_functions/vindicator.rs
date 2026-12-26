use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_data::{
    Block,
    block_properties::{DoubleBlockHalf, HorizontalFacing, OakDoorLikeProperties},
    data_component_impl::EquipmentSlot,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};

use crate::{
    entity::{
        EntityBase,
        ageable::AgeableMob,
        mob::{patrol::PatrollingMonster, vindicator::VindicatorEntity},
        passive::villager::VillagerEntity,
    },
    server::server_test_manager::server_world,
};

const ARENA_SIZE: i32 = 13;
const ARENA_HEIGHT: i32 = 5;
const VINDICATOR_POS: Vector3<f64> = Vector3::new(6.5, 1.0, 6.5);
const IDLE_TICKS: u32 = 100;

async fn build_arena(test: &GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_SIZE, ARENA_HEIGHT, ARENA_SIZE)
        .await?;
    test.build_floor(ARENA_SIZE, ARENA_SIZE, &Block::STONE)
        .await?;
    for x in 0..ARENA_SIZE {
        for z in 0..ARENA_SIZE {
            if x == 0 || x == ARENA_SIZE - 1 || z == 0 || z == ARENA_SIZE - 1 {
                for y in 1..=2 {
                    test.set_block_default(&BlockPos::new(x, y, z), &Block::STONE)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn spawn(
    test: &GameTestContext,
    name: &str,
    pos: Vector3<f64>,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let handle = test.spawn_entity(name, pos).await?;
    let world = server_world(test)?;
    world
        .get_entity_by_id(handle.entity_id())
        .ok_or_else(|| GameTestError::World(format!("Spawned {name} is missing")))
}

pub(super) async fn spawn_passive(
    test: &GameTestContext,
    name: &str,
    pos: Vector3<f64>,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let handle = test.spawn_entity(name, pos).await?;
    handle.set_no_ai(true)?;
    let world = server_world(test)?;
    world
        .get_entity_by_id(handle.entity_id())
        .ok_or_else(|| GameTestError::World(format!("Spawned {name} is missing")))
}

pub(super) fn health(entity: &Arc<dyn EntityBase>) -> f32 {
    entity
        .get_living_entity()
        .map_or(0.0, |living| living.health.load())
}

async fn spawn_vindicator(
    test: &GameTestContext,
    johnny: bool,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let vindicator = spawn(test, "minecraft:vindicator", VINDICATOR_POS).await?;
    if johnny {
        vindicator.set_custom_name(TextComponent::text("Johnny"));
    }
    Ok(vindicator)
}

pub(super) async fn test_vindicator_johnny_attacks_non_player_mobs(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_arena(&test).await?;
    spawn_vindicator(&test, true).await?;
    let cow = spawn_passive(&test, "minecraft:cow", Vector3::new(9.5, 1.0, 6.5)).await?;
    let full = health(&cow);

    test.succeed_when(move |test| {
        let cow = cow.clone();
        async move {
            test.assert_true(
                health(&cow) < full,
                "Johnny vindicator has not hurt the cow yet",
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_mob_walks_through_open_door(test: GameTestContext) -> GameTestResult<()> {
    build_arena(&test).await?;
    let door_z = ARENA_SIZE / 2;
    for z in 1..ARENA_SIZE - 1 {
        for (y, half) in [(1, DoubleBlockHalf::Lower), (2, DoubleBlockHalf::Upper)] {
            let pos = BlockPos::new(8, y, z);
            if z == door_z {
                let mut door = OakDoorLikeProperties::default(&Block::IRON_DOOR);
                door.facing = HorizontalFacing::East;
                door.half = half;
                door.open = true;
                let state = test
                    .world()
                    .rotate_block_state(
                        door.to_state_id(&Block::IRON_DOOR),
                        test.placement().rotation(),
                    )
                    .await?;
                test.set_block(&pos, state).await?;
            } else {
                test.set_block_default(&pos, &Block::STONE).await?;
            }
        }
    }
    spawn_vindicator(&test, true).await?;
    let cow = spawn_passive(&test, "minecraft:cow", Vector3::new(11.5, 1.0, 6.5)).await?;
    let full = health(&cow);

    test.succeed_when(move |test| {
        let cow = cow.clone();
        async move {
            test.assert_true(
                health(&cow) < full,
                "The vindicator has not reached the cow behind the open door yet",
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_vindicator_without_johnny_name_leaves_mobs_alone(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_arena(&test).await?;
    spawn_vindicator(&test, false).await?;
    let cow = spawn_passive(&test, "minecraft:cow", Vector3::new(9.5, 1.0, 6.5)).await?;
    let full = health(&cow);

    test.start_sequence()
        .then_idle(IDLE_TICKS)
        .then_execute(move |test| {
            let cow = cow.clone();
            async move {
                test.assert_true(
                    health(&cow) >= full,
                    "A vindicator that is not named Johnny hurt a cow",
                )
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_vindicator_ignores_baby_villager(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_arena(&test).await?;
    spawn_vindicator(&test, false).await?;
    // The baby is alone first, so nothing else can draw the vindicator's attention.
    let baby = spawn_passive(&test, "minecraft:villager", Vector3::new(8.5, 1.0, 6.5)).await?;
    if let Some(villager) = baby.cast_any().downcast_ref::<VillagerEntity>() {
        villager.set_baby(true);
    }
    let baby_full = health(&baby);
    let adult = Arc::new(Mutex::new(None::<Arc<dyn EntityBase>>));
    let spawned_adult = adult.clone();

    test.start_sequence()
        .then_idle(IDLE_TICKS)
        .then_execute(move |test| {
            let baby = baby.clone();
            let adult = spawned_adult.clone();
            async move {
                test.assert_true(
                    health(&baby) >= baby_full,
                    "Vindicator attacked a baby villager",
                )?;
                let villager =
                    spawn_passive(&test, "minecraft:villager", Vector3::new(4.5, 1.0, 6.5)).await?;
                *adult.lock().unwrap_or_else(PoisonError::into_inner) = Some(villager);
                Ok(())
            }
        })
        // Proves the vindicator was able to attack a villager at all.
        .then_wait_until(move |test| {
            let adult = adult.clone();
            async move {
                let hurt = adult
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|adult| {
                        adult
                            .get_living_entity()
                            .is_some_and(|living| living.health.load() < living.get_max_health())
                    });
                test.assert_true(hurt, "Vindicator has not hurt the adult villager yet")
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_vindicator_ignores_dropped_items(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_arena(&test).await?;
    let vindicator = spawn_vindicator(&test, false).await?;
    test.spawn_item_at("minecraft:diamond_sword", 1, Vector3::new(8.5, 1.25, 6.5))
        .await?;

    test.start_sequence()
        .then_idle(IDLE_TICKS)
        .then_execute(move |test| {
            let vindicator = vindicator.clone();
            async move {
                let Some(vindicator) = vindicator.cast_any().downcast_ref::<VindicatorEntity>()
                else {
                    return Err(test.fail("Spawned vindicator has the wrong type"));
                };
                let head_empty = vindicator
                    .mob_entity
                    .living_entity
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&EquipmentSlot::HEAD)
                    .is_empty();
                test.assert_true(
                    head_empty && !vindicator.is_patrol_leader(),
                    "Vindicator turned a dropped item into a raid banner",
                )?;
                test.assert_item_entity_present(
                    "minecraft:diamond_sword",
                    &BlockPos::new(8, 1, 6),
                    2.0,
                )
                .await
            }
        })
        .then_succeed();
    Ok(())
}
