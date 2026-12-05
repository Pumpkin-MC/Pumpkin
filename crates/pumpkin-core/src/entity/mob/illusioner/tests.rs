use std::sync::{Arc, atomic::Ordering::Relaxed};

use pumpkin_data::{
    data_component_impl::{BannerPatternsImpl, EquipmentSlot},
    effect::StatusEffect,
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    difficulty::Difficulty,
    math::{vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::chunk::ChunkData;

use super::{IllusionerEntity, spell_effect};
use crate::{
    entity::{
        Entity, EntityBase,
        ai::test_support,
        living::LivingEntity,
        mob::{
            Mob,
            patrol::PatrollingMonster,
            raider::{Raider, is_ominous_banner},
            spawn::EntitySpawnReason,
        },
    },
    world::World,
};

fn illusioner(world: &Arc<World>) -> Arc<IllusionerEntity> {
    let mob = IllusionerEntity::new(Entity::new(
        world.clone(),
        Vector3::new(4.5, 64.0, 4.5),
        &EntityType::ILLUSIONER,
    ));
    // Start on a full selector pass for either entity-ID parity.
    let entity = mob.get_entity();
    entity.tick_count.store(9 + entity.entity_id % 2, Relaxed);
    mob
}

fn target(world: &Arc<World>) -> Arc<LivingEntity> {
    Arc::new(LivingEntity::new(Entity::new(
        world.clone(),
        Vector3::new(8.5, 64.0, 4.5),
        &EntityType::IRON_GOLEM,
    )))
}

fn run_ai(mob: &IllusionerEntity, ticks: u32) {
    for _ in 0..ticks {
        mob.get_entity().tick_count.fetch_add(1, Relaxed);
        mob.mob_entity.server_ai_step(mob, mob);
    }
}

#[tokio::test]
async fn spawn_equips_the_bow_and_preserves_the_patrol_captain()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let captain = illusioner(&world);
    captain.get_patrol_data().patrol_leader.store(true, Relaxed);
    assert!(!captain.is_captain());
    captain.finalize_spawn(&world, EntitySpawnReason::Event, None);
    assert!(captain.is_captain());
    assert!(captain.is_patrol_leader());
    assert!(!captain.is_patrolling());
    let banner = {
        let equipment = captain
            .mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(equipment.get(&EquipmentSlot::MAIN_HAND).item, &Item::BOW);
        equipment.get(&EquipmentSlot::HEAD)
    };
    assert!(is_ominous_banner(&banner));
    assert_eq!(
        banner
            .get_data_component::<BannerPatternsImpl>()
            .map(|p| p.layers.len()),
        Some(8)
    );
    assert!(!is_ominous_banner(&ItemStack::new(1, &Item::WHITE_BANNER)));
    assert_eq!(captain.mob_entity.drop_chance(&EquipmentSlot::HEAD), 2.0);

    let patrol = illusioner(&world);
    patrol.finalize_spawn(&world, EntitySpawnReason::Patrol, None);
    assert!(patrol.is_patrolling());
    assert!(!patrol.is_patrol_leader());
    assert!(patrol.mob_entity.is_slot_empty(&EquipmentSlot::HEAD));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn short_spell_ticks_survive_loading_and_resume_counting_down()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let mob = illusioner(&world);
    let mut data = NbtCompound::new();
    data.put_short("SpellTicks", 120);
    mob.read_nbt_non_mut(&data);
    run_ai(&mob, 1);
    let mut saved = NbtCompound::new();
    mob.write_nbt(&mut saved);
    assert_eq!(saved.get_int("SpellTicks"), Some(119));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn mirror_warms_up_and_survives_a_reload() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let mob = illusioner(&world);
    let enemy = target(&world);
    mob.mob_entity.set_target(Some(enemy.clone()));
    let living = &mob.mob_entity.living_entity;

    run_ai(&mob, 18);
    assert!(!living.has_effect(&StatusEffect::INVISIBILITY));
    run_ai(&mob, 1);
    assert_eq!(
        living
            .get_effect(&StatusEffect::INVISIBILITY)
            .map(|e| e.duration),
        Some(1200)
    );
    assert!(!enemy.has_effect(&StatusEffect::BLINDNESS));

    let mut nbt = NbtCompound::new();
    mob.write_nbt(&mut nbt);
    let reloaded = illusioner(&world);
    reloaded.read_nbt_non_mut(&nbt);
    assert!(reloaded.get_entity().invisible.load(Relaxed));
    assert!(
        reloaded
            .mob_entity
            .living_entity
            .remove_effect(&StatusEffect::INVISIBILITY)
    );
    assert!(!reloaded.get_entity().invisible.load(Relaxed));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn losing_the_target_interrupts_mirror_but_keeps_its_cooldown()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    world.set_difficulty(Difficulty::Easy);
    let mob = illusioner(&world);
    let enemy = target(&world);
    mob.mob_entity.set_target(Some(enemy.clone()));
    run_ai(&mob, 6);
    mob.mob_entity.set_target(None);
    run_ai(&mob, 14);
    mob.mob_entity.set_target(Some(enemy.clone()));
    run_ai(&mob, 338);
    assert!(!mob.get_entity().invisible.load(Relaxed));
    run_ai(&mob, 1);
    assert!(mob.get_entity().invisible.load(Relaxed));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn blindness_requires_local_difficulty_and_a_new_target()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    world.set_difficulty(Difficulty::Normal);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    // In a new Normal world these inhabited times put local difficulty at 2.0 and just above.
    chunk.inhabited_time.store(1_200_000, Relaxed);
    let mob = illusioner(&world);
    let first = target(&world);
    let second = target(&world);
    mob.mob_entity.set_target(Some(first.clone()));
    run_ai(&mob, 60);
    assert!(!first.has_effect(&StatusEffect::BLINDNESS));

    chunk.inhabited_time.store(1_200_100, Relaxed);
    run_ai(&mob, 20);
    assert_eq!(
        first
            .get_effect(&StatusEffect::BLINDNESS)
            .map(|e| e.duration),
        Some(400)
    );
    first.remove_effect(&StatusEffect::BLINDNESS);
    run_ai(&mob, 182);
    assert!(!first.has_effect(&StatusEffect::BLINDNESS));
    mob.mob_entity.set_target(Some(second.clone()));
    run_ai(&mob, 20);
    assert!(second.has_effect(&StatusEffect::BLINDNESS));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn blindness_remembers_the_target_at_warmup_but_hits_the_current_target()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    world.set_difficulty(Difficulty::Hard);
    let mob = illusioner(&world);
    mob.mob_entity
        .living_entity
        .add_effect(spell_effect(&StatusEffect::INVISIBILITY, 1200));
    let first = target(&world);
    let second = target(&world);
    mob.mob_entity.set_target(Some(first.clone()));
    run_ai(&mob, 4);
    mob.mob_entity.set_target(Some(second.clone()));
    run_ai(&mob, 16);
    assert!(second.has_effect(&StatusEffect::BLINDNESS));
    mob.mob_entity.set_target(Some(first.clone()));
    run_ai(&mob, 200);
    assert!(!first.has_effect(&StatusEffect::BLINDNESS));
    world.level.shutdown().await;
    Ok(())
}
