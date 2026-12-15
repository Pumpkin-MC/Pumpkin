use std::sync::Arc;

use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::poi_type::PoiType;
use pumpkin_protocol::bedrock::packets::server::actor_event::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::poi::Occupancy;
use rand::RngExt;

use super::super::super::BrainTick;
use super::super::super::memory::{GlobalPos, MemoryModuleId, MemoryStatus, types};
use super::super::timed::Behavior;
use super::super::utils;
use crate::entity::EntityBase;
use crate::entity::ageable::AgeableMob;
use crate::entity::mob::Mob;
use crate::entity::passive::villager::VillagerEntity;
use crate::world::World;

const DURATION: i32 = 350;
const BIRTH_DELAY: i32 = 275;
const BIRTH_DELAY_SPREAD: i32 = 50;
const CLOSE_ENOUGH_DISTANCE: i32 = 2;
const SPEED_MODIFIER: f32 = 0.5;
const INTERACTION_DISTANCE_SQR: f64 = 5.0;
const BED_SEARCH_RANGE: i32 = 48;
const HEART_CHANCE: i32 = 35;

const ENTRY_CONDITIONS: [(MemoryModuleId, MemoryStatus); 2] = [
    (types::BREED_TARGET.id(), MemoryStatus::ValuePresent),
    (
        types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
        MemoryStatus::ValuePresent,
    ),
];

pub struct VillagerMakeLove {
    birth_timestamp: i64,
}

impl Default for VillagerMakeLove {
    fn default() -> Self {
        Self::new()
    }
}

impl VillagerMakeLove {
    #[must_use]
    pub const fn new() -> Self {
        Self { birth_timestamp: 0 }
    }
}

fn breeding_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    tick.state
        .get(types::BREED_TARGET)
        .filter(|target| target.get_entity().entity_type == &EntityType::VILLAGER)
        .cloned()
}

fn is_breeding_possible(tick: &BrainTick<'_>) -> bool {
    let Some(target) = breeding_target(tick) else {
        return false;
    };
    let body_can_breed = tick
        .mob
        .cast_any()
        .downcast_ref::<VillagerEntity>()
        .is_some_and(VillagerEntity::can_breed);
    let target_can_breed = target
        .cast_any()
        .downcast_ref::<VillagerEntity>()
        .is_some_and(VillagerEntity::can_breed);
    utils::target_is_valid(&tick.visibility(), types::BREED_TARGET, |target| {
        target.get_entity().entity_type == &EntityType::VILLAGER
    }) && body_can_breed
        && target_can_breed
}

/// Returns true when the parents could not find a free, reachable bed.
fn try_to_give_birth(world: &Arc<World>, mob: &dyn Mob, target: &dyn EntityBase) -> bool {
    let Some(body) = mob.cast_any().downcast_ref::<VillagerEntity>() else {
        return false;
    };
    let Some(partner) = target.cast_any().downcast_ref::<VillagerEntity>() else {
        return false;
    };
    if !is_present_in(world, body) || !is_present_in(world, partner) {
        return false;
    }

    body.eat_and_digest_food();
    partner.eat_and_digest_food();
    let Some(bed) = take_vacant_bed(world, body) else {
        return true;
    };
    if !spawn_child(world, body, partner, bed) {
        world
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release(&bed);
    }
    false
}

fn spawn_child(
    world: &Arc<World>,
    body: &VillagerEntity,
    partner: &VillagerEntity,
    bed: BlockPos,
) -> bool {
    let Some(child) = body.get_breed_offspring(world, partner) else {
        return false;
    };
    body.set_age(6000);
    partner.set_age(6000);
    child.set_age(-24000);
    child.get_entity().set_pos(body.get_entity().pos.load());
    child.get_entity().yaw.store(0.0);
    child.get_entity().pitch.store(0.0);
    if !world.spawn_entity(child.clone()) || !is_present_in(world, child.as_ref()) {
        return false;
    }
    world.send_entity_status(
        child.get_entity(),
        EntityStatus::LoveHearts,
        ActorEventID::LoveHearts,
    );
    // Settle the reservation even if a spawn or packet listener replaced a parent's Brain.
    let child_mob = child.get_mob_entity();
    if !is_present_in(world, child.as_ref()) || !child_mob.living_entity.is_alive() {
        return false;
    }
    let Some(dimension) = Dimension::from_name(world.dimension.minecraft_name) else {
        return false;
    };
    let home = GlobalPos::new(dimension, bed);
    child_mob.with_brain(child.as_ref(), |brain| {
        if brain.get(types::HOME).is_none() {
            brain.set(types::HOME, home);
        }
        brain.get(types::HOME) == Some(&home)
    })
}

fn is_present_in(world: &Arc<World>, villager: &dyn EntityBase) -> bool {
    let entity = villager.get_entity();
    !entity.is_removed() && Arc::ptr_eq(&entity.world.load(), world)
}

impl Behavior for VillagerMakeLove {
    fn entry_conditions(&self) -> &[(MemoryModuleId, MemoryStatus)] {
        &ENTRY_CONDITIONS
    }

    fn min_duration(&self) -> i32 {
        DURATION
    }

    fn max_duration(&self) -> i32 {
        DURATION
    }

    fn check_extra_start_conditions(&mut self, tick: &mut BrainTick<'_>) -> bool {
        is_breeding_possible(tick)
    }

    fn can_still_use(&mut self, tick: &mut BrainTick<'_>) -> bool {
        tick.time <= self.birth_timestamp && is_breeding_possible(tick)
    }

    fn start(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = breeding_target(tick) else {
            return;
        };
        utils::lock_gaze_and_walk_to_each_other(
            tick,
            &target,
            SPEED_MODIFIER,
            CLOSE_ENOUGH_DISTANCE,
        );
        defer_parent_status(tick, target, || {
            (EntityStatus::InLoveHearts, ActorEventID::InLoveHearts)
        });
        let duration = BIRTH_DELAY + tick.mob.get_random().random_range(0..BIRTH_DELAY_SPREAD);
        self.birth_timestamp = tick.time + i64::from(duration);
    }

    fn tick(&mut self, tick: &mut BrainTick<'_>) {
        let Some(target) = breeding_target(tick) else {
            return;
        };
        if tick
            .mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target.get_entity().pos.load())
            > INTERACTION_DISTANCE_SQR
        {
            return;
        }
        utils::lock_gaze_and_walk_to_each_other(
            tick,
            &target,
            SPEED_MODIFIER,
            CLOSE_ENOUGH_DISTANCE,
        );
        if tick.time >= self.birth_timestamp {
            let world = tick.world.clone();
            let partner = target.clone();
            tick.defer_with_update(
                move |mob| try_to_give_birth(&world, mob, partner.as_ref()),
                move |tick, no_bed| {
                    if no_bed {
                        defer_parent_status(tick, target, || {
                            (EntityStatus::VillagerAngry, ActorEventID::VillagerAngry)
                        });
                    }
                },
            );
        } else if tick.mob.get_random().random_range(0..HEART_CHANCE) == 0 {
            defer_parent_status(tick, target, || {
                (EntityStatus::LoveHearts, ActorEventID::LoveHearts)
            });
        }
    }

    fn stop(&mut self, tick: &mut BrainTick<'_>, _timed_out: bool) {
        tick.state.erase(types::BREED_TARGET.id());
    }

    fn debug_name(&self) -> &'static str {
        "VillagerMakeLove"
    }
}

fn take_vacant_bed(world: &World, mob: &dyn Mob) -> Option<BlockPos> {
    let center = mob.get_entity().block_pos.load();
    let candidates = world
        .portal_poi
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_records_in_range(
            &|poi_type| poi_type == PoiType::Home,
            center,
            BED_SEARCH_RANGE,
            Occupancy::HasSpace,
        );
    let bed = candidates
        .into_iter()
        .find(|record| can_reach(mob, record.pos, record.poi_type))?;
    world
        .portal_poi
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .acquire_ticket(&bed.pos)
        .then_some(bed.pos)
}

fn can_reach(mob: &dyn Mob, poi_pos: BlockPos, poi_type: PoiType) -> bool {
    let mob_entity = mob.get_mob_entity();
    let mut navigator = mob_entity
        .navigator
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    navigator
        .create_path_to_targets(
            &mob_entity.living_entity,
            &[poi_pos],
            poi_type.valid_range(),
        )
        .is_some_and(|path| path.can_reach())
}

fn defer_parent_status(
    tick: &mut BrainTick<'_>,
    partner: Arc<dyn EntityBase>,
    status: fn() -> (EntityStatus, ActorEventID),
) {
    let world = tick.world.clone();
    tick.defer(move |_| {
        if is_present_in(&world, partner.as_ref()) {
            let (java, bedrock) = status();
            world.send_entity_status(partner.get_entity(), java, bedrock);
        }
    });
    let world = tick.world.clone();
    tick.defer(move |mob| {
        let (java, bedrock) = status();
        world.send_entity_status(mob.get_entity(), java, bedrock);
    });
}
