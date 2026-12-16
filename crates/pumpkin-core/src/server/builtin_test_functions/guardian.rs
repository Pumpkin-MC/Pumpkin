use pumpkin_data::{Block, damage::DamageType};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use super::vindicator::{health, spawn, spawn_passive};

const POOL_SIZE: i32 = 13;
const POOL_HEIGHT: i32 = 6;
const WATER_DEPTH: i32 = 3;
/// Vanilla aims for 10 ticks and charges for 80 before the first hit.
const FIRST_HIT_NOT_BEFORE: u32 = 89;
/// 1 magic and 6 melee, the second only counting what exceeds the first.
const BEAM_HIT_DAMAGE: f32 = 6.0;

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

pub(super) async fn test_guardian_beam_hurts_squid(test: GameTestContext) -> GameTestResult<()> {
    build_pool(&test).await?;
    spawn(&test, "minecraft:guardian", Vector3::new(3.5, 1.5, 6.5)).await?;
    let squid = spawn_passive(&test, "minecraft:squid", Vector3::new(9.5, 1.5, 6.5)).await?;
    let full = health(&squid);
    let early_squid = squid.clone();
    let damaged_squid = squid.clone();

    test.start_sequence()
        .then_idle(FIRST_HIT_NOT_BEFORE)
        .then_execute(move |test| {
            let squid = early_squid.clone();
            async move { test.assert_true(health(&squid) == full, "The beam hit without charging") }
        })
        .then_wait_until(move |test| {
            let squid = squid.clone();
            async move {
                test.assert_true(
                    health(&squid) < full,
                    "Expected the guardian beam to hurt the squid",
                )
            }
        })
        .then_execute(move |test| {
            let squid = damaged_squid.clone();
            async move {
                test.assert_true(
                    health(&squid) == full - BEAM_HIT_DAMAGE,
                    "Expected six damage from the first beam",
                )
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_guardian_thorns_hurt_a_melee_attacker(
    test: GameTestContext,
) -> GameTestResult<()> {
    build_pool(&test).await?;
    let guardian = spawn_passive(&test, "minecraft:guardian", Vector3::new(6.5, 1.5, 6.5)).await?;
    let cow = spawn_passive(&test, "minecraft:cow", Vector3::new(8.5, 1.5, 6.5)).await?;
    let full = health(&cow);
    let hit = |damage_type, amount| {
        guardian.damage_with_context(
            guardian.as_ref(),
            amount,
            damage_type,
            None,
            Some(cow.as_ref()),
            Some(cow.as_ref()),
        );
    };

    hit(DamageType::MAGIC, 1.0);
    test.assert_true(
        health(&cow) == full,
        "Thorns answered a damage type that avoids them",
    )?;
    hit(DamageType::MOB_ATTACK, 2.0);

    test.succeed_when(move |test| {
        let cow = cow.clone();
        async move {
            test.assert_true(
                health(&cow) == full - 2.0,
                "The guardian did not hurt its attacker",
            )
        }
    })?;
    Ok(())
}
