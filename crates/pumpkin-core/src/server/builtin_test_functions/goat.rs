use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::{Block, environment_attribute::Activity, item::Item, item_stack::ItemStack};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::{
    entity::{
        EntityBase,
        ageable::AgeableMob,
        ai::brain::{
            BrainTick,
            memory::types,
            sensing::{NearestLivingEntitySensor, Sensor},
        },
        passive::{cow::CowEntity, goat::GoatEntity},
    },
    server::server_test_manager::server_world,
    world::World,
};

const ARENA_WIDTH: i32 = 11;
const ARENA_HEIGHT: i32 = 5;
const ARENA_DEPTH: i32 = 7;

const GOAT_START_POS: Vector3<f64> = Vector3::new(1.5, 1.0, 3.5);
const COW_START_POS: Vector3<f64> = Vector3::new(6.5, 1.0, 3.5);
const HORN_LOG_BOTTOM: BlockPos = BlockPos::new(4, 1, 3);

async fn build_ram_arena(test: &GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_WIDTH, ARENA_HEIGHT, ARENA_DEPTH)
        .await?;
    test.build_floor(ARENA_WIDTH, ARENA_DEPTH, &Block::STONE)
        .await?;
    for x in 0..ARENA_WIDTH {
        for z in 0..ARENA_DEPTH {
            if x == 0 || x == ARENA_WIDTH - 1 || z == 0 || z == ARENA_DEPTH - 1 {
                test.set_block_default(&BlockPos::new(x, 1, z), &Block::STONE)
                    .await?;
                test.set_block_default(&BlockPos::new(x, 2, z), &Block::STONE)
                    .await?;
            }
        }
    }
    Ok(())
}

fn find_goat(world: &World, entity_id: i32) -> Option<Arc<dyn EntityBase>> {
    world
        .get_entity_by_id(entity_id)
        .filter(|entity| entity.cast_any().is::<GoatEntity>())
}

async fn spawn_ram_ready_goat(
    test: &GameTestContext,
    world: &World,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let handle = test.spawn_entity("minecraft:goat", GOAT_START_POS).await?;
    let entity = find_goat(world, handle.entity_id())
        .ok_or_else(|| GameTestError::World("Spawned goat is missing".to_string()))?;
    if let Some(goat) = entity.cast_any().downcast_ref::<GoatEntity>() {
        goat.set_baby(false);
        goat.set_has_left_horn(true);
        goat.set_has_right_horn(true);
        // Face the target across the arena so all 4 GameTest rotations start with the same relative orientation.
        goat.get_entity().look_at(test.absolute_vec(COW_START_POS));
        // Ground spawned goats before tick 1 PrepareRam pathfinding and switch straight to RAM
        // so Idle random strolls cannot move the goat or bump the stationary target cow.
        goat.get_entity().on_ground.store(true, Ordering::Relaxed);
        goat.mob_entity.with_brain(goat, |brain| {
            brain.erase(types::RAM_COOLDOWN_TICKS.id());
            brain.set(types::LONG_JUMP_COOLDOWN_TICKS, 1_000);
            brain.set_active_activity_to_first_valid(&[
                Activity::Ram,
                Activity::LongJump,
                Activity::Idle,
            ]);
        });
    }
    Ok(entity)
}

pub(super) async fn test_goat_milking_adult_and_baby(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;

    let player = test
        .spawn_simulated_player(
            "GoatMilkTester",
            Vector3::new(1.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    let adult_handle = test
        .spawn_entity("minecraft:goat", Vector3::new(3.5, 1.0, 2.0))
        .await?;
    let baby_handle = test
        .spawn_entity("minecraft:goat", Vector3::new(3.5, 1.0, 3.0))
        .await?;
    adult_handle.set_no_ai(true)?;
    baby_handle.set_no_ai(true)?;

    let world = server_world(&test)?;
    let adult_entity = find_goat(&world, adult_handle.entity_id())
        .ok_or_else(|| GameTestError::World("Adult goat is missing".to_string()))?;
    if let Some(adult) = adult_entity.cast_any().downcast_ref::<GoatEntity>() {
        adult.set_baby(false);
    }
    let baby_entity = find_goat(&world, baby_handle.entity_id())
        .ok_or_else(|| GameTestError::World("Baby goat is missing".to_string()))?;
    if let Some(baby) = baby_entity.cast_any().downcast_ref::<GoatEntity>() {
        baby.set_baby(true);
    }

    player.set_held_item(Hand::Right, ItemStack::new(1, &Item::BUCKET))?;
    player.interact_with(&baby_handle, Hand::Right)?;
    test.assert_true(
        player.held_item(Hand::Right).get_item() == &Item::BUCKET,
        "Milking a baby goat should not fill or consume the bucket",
    )?;

    player.interact_with(&adult_handle, Hand::Right)?;
    test.assert_true(
        player.held_item(Hand::Right).get_item() == &Item::MILK_BUCKET,
        "Milking an adult goat should produce a milk bucket",
    )?;

    test.succeed();
    Ok(())
}

pub(super) async fn test_goat_rams_target_with_damage_and_knockback(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_ram_arena(&test).await?;
    let world = server_world(&test)?;

    let cow_handle = test.spawn_entity("minecraft:cow", COW_START_POS).await?;
    let cow_entity = world
        .get_entity_by_id(cow_handle.entity_id())
        .ok_or_else(|| GameTestError::World("Target cow is missing".to_string()))?;
    if let Some(cow) = cow_entity.cast_any().downcast_ref::<CowEntity>() {
        cow.set_baby(false);
        cow.mob_entity.goals_selector.clear(cow);
        cow.get_entity().on_ground.store(true, Ordering::Relaxed);
    }
    let initial_cow_pos = cow_entity.get_entity().pos.load();

    let goat_entity = spawn_ram_ready_goat(&test, &world).await?;
    let goat = goat_entity
        .cast_any()
        .downcast_ref::<GoatEntity>()
        .ok_or_else(|| GameTestError::World("Expected a goat".to_string()))?;
    // Start ram preparation on the first tick regardless of the sensor's random initial delay.
    goat.mob_entity.with_brain(goat, |brain| {
        NearestLivingEntitySensor.do_tick(&mut BrainTick {
            state: brain,
            world: &world,
            mob: goat,
            time: world.get_world_age(),
        });
    });

    test.succeed_when(move |test| {
        let cow_entity = cow_entity.clone();
        let goat_entity = goat_entity.clone();
        async move {
            let Some(cow_living) = cow_entity.get_living_entity() else {
                return Err(test.fail("Cow has no LivingEntity"));
            };
            let current_pos = cow_entity.get_entity().pos.load();
            let health = cow_living.health.load();
            let on_cooldown = goat_entity
                .cast_any()
                .downcast_ref::<GoatEntity>()
                .is_some_and(|goat| {
                    goat.mob_entity.with_brain(goat, |brain| {
                        brain.has_memory_value(types::RAM_COOLDOWN_TICKS.id())
                            && !brain.has_memory_value(types::RAM_TARGET.id())
                    })
                });
            test.assert_true(
                health < 10.0
                    && current_pos.squared_distance_to_vec(&initial_cow_pos) > 0.25
                    && on_cooldown,
                format!(
                    "Goat has not completed ram hit yet (cow health={health}, moved_sq={}, on_cooldown={on_cooldown})",
                    current_pos.squared_distance_to_vec(&initial_cow_pos),
                ),
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_goat_snaps_horn_on_block(test: GameTestContext) -> GameTestResult<()> {
    build_ram_arena(&test).await?;
    let world = server_world(&test)?;

    let cow_handle = test.spawn_entity("minecraft:cow", COW_START_POS).await?;
    cow_handle.set_no_ai(true)?;
    let cow_entity = world
        .get_entity_by_id(cow_handle.entity_id())
        .ok_or_else(|| GameTestError::World("Target cow is missing".to_string()))?;
    let goat_entity = spawn_ram_ready_goat(&test, &world).await?;

    let placed_flag = Arc::new(AtomicBool::new(false));
    let goat_for_tick = goat_entity.clone();
    test.on_each_tick(move |test| {
        let goat_entity = goat_for_tick.clone();
        let cow_entity = cow_entity.clone();
        let placed_flag = placed_flag.clone();
        async move {
            if placed_flag.load(Ordering::Relaxed) {
                return Ok(());
            }
            let has_ram_target = goat_entity
                .cast_any()
                .downcast_ref::<GoatEntity>()
                .is_some_and(|goat| {
                    goat.mob_entity
                        .with_brain(goat, |brain| brain.has_memory_value(types::RAM_TARGET.id()))
                });
            if has_ram_target && !placed_flag.swap(true, Ordering::Relaxed) {
                cow_entity.get_entity().remove();
                for z in 1..ARENA_DEPTH - 1 {
                    test.set_block_default(
                        &BlockPos::new(HORN_LOG_BOTTOM.0.x, 1, z),
                        &Block::OAK_LOG,
                    )
                    .await?;
                    test.set_block_default(
                        &BlockPos::new(HORN_LOG_BOTTOM.0.x, 2, z),
                        &Block::OAK_LOG,
                    )
                    .await?;
                }
            }
            Ok(())
        }
    });

    test.succeed_when(move |test| {
        let goat_entity = goat_entity.clone();
        async move {
            let horn_lost = goat_entity
                .cast_any()
                .downcast_ref::<GoatEntity>()
                .is_some_and(|goat| !goat.has_left_horn() || !goat.has_right_horn());
            test.assert_true(horn_lost, "Goat has not snapped a horn yet")?;
            test.assert_item_entity_present("minecraft:goat_horn", &HORN_LOG_BOTTOM, 4.0)
                .await
        }
    })?;
    Ok(())
}
