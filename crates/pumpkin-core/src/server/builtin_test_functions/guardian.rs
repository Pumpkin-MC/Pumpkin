use std::sync::Arc;

use pumpkin_data::{Block, damage::DamageType};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{entity::EntityBase, server::server_test_manager::server_world};

const POOL_SIZE: i32 = 13;
const POOL_HEIGHT: i32 = 6;
const WATER_DEPTH: i32 = 3;

async fn build_pool(test: &GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(POOL_SIZE, POOL_HEIGHT, POOL_SIZE)
        .await?;
    test.build_floor(POOL_SIZE, POOL_SIZE, &Block::STONE)
        .await?;
    for x in 0..POOL_SIZE {
        for z in 0..POOL_SIZE {
            let wall = x == 0 || x == POOL_SIZE - 1 || z == 0 || z == POOL_SIZE - 1;
            let block = if wall { &Block::STONE } else { &Block::WATER };
            for y in 1..=WATER_DEPTH {
                test.set_block_default(&BlockPos::new(x, y, z), block)
                    .await?;
            }
        }
    }
    Ok(())
}

async fn spawn(
    test: &GameTestContext,
    name: &str,
    pos: Vector3<f64>,
    ai: bool,
) -> GameTestResult<Arc<dyn EntityBase>> {
    let handle = test.spawn_entity(name, pos).await?;
    handle.set_no_ai(!ai)?;
    server_world(test)?
        .get_entity_by_id(handle.entity_id())
        .ok_or_else(|| GameTestError::World(format!("Spawned {name} is missing")))
}

fn health(entity: &Arc<dyn EntityBase>) -> f32 {
    entity
        .get_living_entity()
        .map_or(0.0, |living| living.health.load())
}

pub(super) async fn test_guardian_beam_hurts_squid(test: GameTestContext) -> GameTestResult<()> {
    build_pool(&test).await?;
    spawn(
        &test,
        "minecraft:guardian",
        Vector3::new(3.5, 1.5, 6.5),
        true,
    )
    .await?;
    let squid = spawn(&test, "minecraft:squid", Vector3::new(9.5, 1.5, 6.5), false).await?;
    let full = health(&squid);

    test.succeed_when(move |test| {
        let squid = squid.clone();
        async move {
            test.assert_true(
                health(&squid) < full,
                "The guardian has not hurt the squid yet",
            )
        }
    })?;
    Ok(())
}

pub(super) async fn test_guardian_thorns_hurt_a_melee_attacker(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_pool(&test).await?;
    let guardian = spawn(
        &test,
        "minecraft:guardian",
        Vector3::new(6.5, 1.5, 6.5),
        false,
    )
    .await?;
    let cow = spawn(&test, "minecraft:cow", Vector3::new(8.5, 1.5, 6.5), false).await?;
    let full = health(&cow);

    guardian.damage_with_context(
        guardian.as_ref(),
        1.0,
        DamageType::MOB_ATTACK,
        None,
        Some(cow.as_ref()),
        Some(cow.as_ref()),
    );

    test.succeed_when(move |test| {
        let cow = cow.clone();
        async move {
            test.assert_true(
                health(&cow) <= full - 2.0,
                "The guardian did not hurt its attacker",
            )
        }
    })?;
    Ok(())
}
