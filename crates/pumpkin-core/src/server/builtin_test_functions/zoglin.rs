use crate::plugin::api::events::entity::AttributeCause;
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use pumpkin_data::{
    Block, attributes::Attributes, damage::DamageType, effect::StatusEffect, entity::EntityType,
    environment_attribute::Activity,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

use crate::{
    entity::{
        Entity, EntityBase,
        ageable::AgeableMob,
        mob::{hoglin::HoglinEntity, zoglin::ZoglinEntity},
    },
    server::server_test_manager::server_world,
    world::World,
};

const ARENA_WIDTH: i32 = 9;
const ARENA_HEIGHT: i32 = 5;
const ARENA_DEPTH: i32 = 9;

fn arena_box(test: &GameTestContext) -> BoundingBox {
    let c0 = test.absolute_vec(Vector3::new(0.0, 0.0, 0.0));
    let c1 = test.absolute_vec(Vector3::new(
        f64::from(ARENA_WIDTH),
        f64::from(ARENA_HEIGHT),
        f64::from(ARENA_DEPTH),
    ));
    BoundingBox::new(
        Vector3::new(c0.x.min(c1.x), c0.y.min(c1.y), c0.z.min(c1.z)),
        Vector3::new(c0.x.max(c1.x), c0.y.max(c1.y), c0.z.max(c1.z)),
    )
}

async fn build_arena(test: &GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(ARENA_WIDTH, ARENA_HEIGHT, ARENA_DEPTH)
        .await?;
    test.build_floor(ARENA_WIDTH, ARENA_DEPTH, &Block::STONE)
        .await?;
    for x in 0..ARENA_WIDTH {
        for z in 0..ARENA_DEPTH {
            if x == 0 || x == ARENA_WIDTH - 1 || z == 0 || z == ARENA_DEPTH - 1 {
                for y in 1..3 {
                    test.set_block_default(&BlockPos::new(x, y, z), &Block::STONE)
                        .await?;
                }
            }
        }
    }
    Ok(())
}

fn find_zoglin(world: &World, entity_id: i32) -> Option<Arc<dyn EntityBase>> {
    world
        .get_entity_by_id(entity_id)
        .filter(|entity| entity.cast_any().is::<ZoglinEntity>())
}

fn assert_adult_zoglin_stats(
    test: &GameTestContext,
    entity: &Arc<dyn EntityBase>,
) -> GameTestResult<()> {
    let zoglin = entity
        .cast_any()
        .downcast_ref::<ZoglinEntity>()
        .ok_or_else(|| GameTestError::World("Expected ZoglinEntity".to_string()))?;
    zoglin.set_baby(false);
    let living = &zoglin.mob_entity.living_entity;
    let dims = zoglin.get_entity().entity_dimension.load();
    test.assert_true(
        (living.get_attribute_value(&Attributes::MAX_HEALTH) - 40.0).abs() < 1.0e-6
            && (living.get_attribute_value(&Attributes::ATTACK_DAMAGE) - 6.0).abs() < 1.0e-6
            && (living.get_attribute_value(&Attributes::ATTACK_KNOCKBACK) - 1.0).abs() < 1.0e-6
            && (dims.width - 1.396_484_4).abs() < 1.0e-6
            && (dims.height - 1.4).abs() < 1.0e-6
            && !entity.damage(entity.as_ref(), 4.0, DamageType::ON_FIRE),
        "Zoglin base attributes, dimensions, or fire immunity failed vanilla parity",
    )
}

fn verify_fight_state(
    test: &GameTestContext,
    world: &World,
    attacker_id: i32,
    cow_id: i32,
    initial_cow_health: f32,
) -> GameTestResult<()> {
    let zoglin = find_zoglin(world, attacker_id)
        .ok_or_else(|| GameTestError::World("Attacker Zoglin missing".to_string()))?;
    let zoglin_ref = zoglin
        .cast_any()
        .downcast_ref::<ZoglinEntity>()
        .ok_or_else(|| GameTestError::World("Expected ZoglinEntity".to_string()))?;
    let activity = zoglin_ref
        .mob_entity
        .with_brain(zoglin_ref, |brain| brain.get_active_non_core_activity());
    let target_id = zoglin_ref
        .mob_entity
        .get_target()
        .map(|t| t.get_entity().entity_id);
    let cow_hurt = world.get_entity_by_id(cow_id).is_some_and(|e| {
        e.get_living_entity().is_some_and(|l| {
            l.health.load() < initial_cow_health && l.get_last_hurt_by_mob_id() == Some(attacker_id)
        })
    });
    let attacking_flag = zoglin_ref.mob_entity.is_attacking();
    test.assert_true(
        activity == Some(Activity::Fight)
            && target_id == Some(cow_id)
            && attacking_flag
            && cow_hurt,
        format!(
            "Zoglin fight parity failed (activity={activity:?}, target_id={target_id:?}, expected_cow={cow_id}, attacking={attacking_flag}, cow_hurt={cow_hurt})"
        ),
    )
}

fn verify_converted_baby_zoglin(
    test: &GameTestContext,
    world: &World,
    hoglin_id: i32,
) -> GameTestResult<()> {
    let hoglin_removed = world.get_entity_by_id(hoglin_id).is_none();
    let bounds = arena_box(test);
    let converted_baby_zoglin = world.get_entities_at_box(&bounds).iter().any(|entity| {
        entity
            .cast_any()
            .downcast_ref::<ZoglinEntity>()
            .is_some_and(|zoglin| {
                let living = &zoglin.mob_entity.living_entity;
                let has_nausea = living
                    .active_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&StatusEffect::NAUSEA)
                    .is_some_and(|eff| {
                        eff.duration > 0 && eff.duration <= 200 && eff.amplifier == 0
                    });
                zoglin.is_baby()
                    && (living.get_attribute_value(&Attributes::ATTACK_DAMAGE) - 0.5).abs() < 1.0e-6
                    && has_nausea
            })
    });
    test.assert_true(
        hoglin_removed && converted_baby_zoglin,
        format!(
            "Overworld Hoglin did not convert to baby Zoglin with Nausea and 0.5 damage (hoglin_removed={hoglin_removed}, converted_baby_zoglin={converted_baby_zoglin})"
        ),
    )
}

pub(super) async fn test_zoglin_parity(test: GameTestContext) -> GameTestResult<()> {
    build_arena(&test).await?;
    let world = server_world(&test)?;

    let attacker_handle = test
        .spawn_entity("minecraft:zoglin", Vector3::new(3.5, 1.0, 4.5))
        .await?;
    let attacker_id = attacker_handle.entity_id();
    let attacker_entity = find_zoglin(&world, attacker_id)
        .ok_or_else(|| GameTestError::World("Spawned Zoglin is missing".to_string()))?;
    assert_adult_zoglin_stats(&test, &attacker_entity)?;

    let creeper_id = test
        .spawn_entity("minecraft:creeper", Vector3::new(4.5, 1.0, 4.5))
        .await?
        .entity_id();
    let decoy_id = test
        .spawn_entity("minecraft:zoglin", Vector3::new(2.5, 1.0, 4.5))
        .await?
        .entity_id();
    if let Some(decoy) = world.get_entity_by_id(decoy_id)
        && let Some(mob) = decoy.get_mob()
    {
        mob.get_mob_entity().set_no_ai(true);
    }
    let cow_id = test
        .spawn_entity("minecraft:cow", Vector3::new(3.5, 1.0, 5.5))
        .await?
        .entity_id();
    let cow_entity = world
        .get_entity_by_id(cow_id)
        .ok_or_else(|| GameTestError::World("Spawned Cow is missing".to_string()))?;
    let cow_living = cow_entity
        .get_living_entity()
        .ok_or_else(|| GameTestError::World("Spawned Cow is not a LivingEntity".to_string()))?;
    cow_living.set_attribute_base(&Attributes::MAX_HEALTH, 100.0, AttributeCause::Unknown);
    cow_living.set_health(100.0);
    let initial_cow_health = cow_living.health.load();

    let world_fight = world.clone();
    let world_convert_spawn = world.clone();
    let world_convert_check = world;
    let convert_hoglin_id = Arc::new(AtomicI32::new(0));
    let convert_hoglin_id_spawn = convert_hoglin_id.clone();

    test.start_sequence()
        .then_wait_until(move |test| {
            let world = world_fight.clone();
            async move {
                verify_fight_state(&test, &world, attacker_id, cow_id, initial_cow_health)
            }
        })
        .then_execute(move |test| {
            let world = world_convert_spawn.clone();
            let id_slot = convert_hoglin_id_spawn.clone();
            async move {
                for id in [attacker_id, cow_id, creeper_id, decoy_id] {
                    if let Some(entity) = world.get_entity_by_id(id) {
                        entity.get_entity().remove();
                    }
                }
                let hoglin = HoglinEntity::new(Entity::new(
                    world.clone(),
                    test.absolute_vec(Vector3::new(4.5, 1.0, 4.5)),
                    &EntityType::HOGLIN,
                ));
                hoglin.set_baby(true);
                hoglin.time_in_overworld.store(295, Ordering::Relaxed);
                if !world.spawn_entity(hoglin.clone()) {
                    return Err(GameTestError::World("Failed to spawn Hoglin".to_string()));
                }
                id_slot.store(hoglin.get_entity().entity_id, Ordering::Relaxed);
                Ok(())
            }
        })
        .then_idle(10)
        .then_execute(move |test| {
            let world = world_convert_check.clone();
            let hoglin_id = convert_hoglin_id.load(Ordering::Relaxed);
            async move { verify_converted_baby_zoglin(&test, &world, hoglin_id) }
        })
        .then_succeed();

    Ok(())
}
