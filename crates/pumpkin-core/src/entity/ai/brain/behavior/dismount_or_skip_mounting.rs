use std::sync::Arc;

use super::super::BrainTick;
use super::super::memory::{MemoryStatus, types};
use super::OneShot;
use crate::entity::EntityBase;

fn is_vehicle_valid(body: &dyn EntityBase, vehicle: &dyn EntityBase, max_dist_sq: f64) -> bool {
    let body_entity = body.get_entity();
    let vehicle_entity = vehicle.get_entity();
    vehicle_entity.is_alive()
        && vehicle_entity
            .pos
            .load()
            .squared_distance_to_vec(&body_entity.pos.load())
            < max_dist_sq
        && Arc::ptr_eq(
            &vehicle_entity.world.load_full(),
            &body_entity.world.load_full(),
        )
}

#[must_use]
pub fn create(
    max_walk_dist_to_ride_target: i32,
    dont_ride_if: impl Fn(&BrainTick<'_>, &Arc<dyn EntityBase>) -> bool + Send + Sync + 'static,
) -> OneShot {
    let max_dist_sq = f64::from(max_walk_dist_to_ride_target * max_walk_dist_to_ride_target);
    OneShot::new(
        "DismountOrSkipMounting",
        vec![(types::RIDE_TARGET.id(), MemoryStatus::Registered)],
        move |tick| {
            let current_vehicle = tick.mob.get_entity().get_vehicle();
            let possible_vehicle = tick.state.get(types::RIDE_TARGET).cloned();
            if current_vehicle.is_none() && possible_vehicle.is_none() {
                return false;
            }
            let Some(vehicle) = current_vehicle.or(possible_vehicle) else {
                return false;
            };
            if !is_vehicle_valid(tick.mob, vehicle.as_ref(), max_dist_sq)
                || dont_ride_if(tick, &vehicle)
            {
                tick.mob.get_entity().stop_riding();
                tick.state.erase(types::RIDE_TARGET.id());
                return true;
            }
            false
        },
    )
}
