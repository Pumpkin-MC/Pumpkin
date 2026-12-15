use std::sync::Arc;

use pumpkin_data::entity::EntityStatus;
use pumpkin_data::villager::VillagerProfession;
use pumpkin_protocol::bedrock::packets::server::actor_event::ActorEventID;

use super::super::super::memory::{GlobalPos, MemoryStatus, types};
use super::super::OneShot;
use super::super::utils::world_for_dimension;
use super::validate_nearby_poi::closer_to_center_than;
use crate::entity::mob::Mob;
use crate::entity::passive::villager::{VillagerData, VillagerEntity};
use crate::world::World;

#[must_use]
pub fn create() -> OneShot {
    OneShot::new(
        "AssignProfessionFromJobSite",
        vec![
            (types::POTENTIAL_JOB_SITE.id(), MemoryStatus::ValuePresent),
            (types::JOB_SITE.id(), MemoryStatus::Registered),
        ],
        move |tick| {
            if !tick.mob.cast_any().is::<VillagerEntity>() {
                return false;
            }
            let Some(global_pos) = tick.state.get(types::POTENTIAL_JOB_SITE).copied() else {
                return false;
            };
            if !closer_to_center_than(global_pos.pos, tick.mob.get_entity().pos.load(), 2.0) {
                return false;
            }
            tick.state.erase(types::POTENTIAL_JOB_SITE.id());
            tick.state.set(types::JOB_SITE, global_pos);
            let world = tick.world.clone();
            tick.defer_with_update(
                move |mob| {
                    world.send_entity_status(
                        mob.get_entity(),
                        EntityStatus::VillagerHappy,
                        ActorEventID::VillagerHappy,
                    );
                },
                move |tick, ()| {
                    if tick.state.get(types::JOB_SITE) != Some(&global_pos) {
                        return;
                    }
                    let world = tick.world.clone();
                    tick.defer_with_update(
                        move |mob| assign_profession(&world, mob, global_pos),
                        |tick, assigned| {
                            if assigned {
                                tick.mob.get_mob_entity().request_refresh_brain();
                            }
                        },
                    );
                },
            );
            true
        },
    )
}

fn assign_profession(world: &Arc<World>, mob: &dyn Mob, site: GlobalPos) -> bool {
    let Some(villager) = mob.cast_any().downcast_ref::<VillagerEntity>() else {
        return false;
    };
    let data = *villager
        .villager_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if data.profession_enum() != VillagerProfession::None {
        return false;
    }
    let Some(poi_world) = world_for_dimension(world, site.dimension) else {
        return false;
    };
    let poi_type = poi_world
        .portal_poi
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_type(&site.pos);
    let Some(profession) = poi_type.and_then(VillagerProfession::from_held_job_site) else {
        return false;
    };
    villager.set_villager_data(VillagerData::new(
        data.type_enum(),
        profession,
        data.level.0,
    ));
    true
}
