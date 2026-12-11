use std::sync::Arc;

use super::super::memory::position_tracker::{EntityTracker, PositionTracker};
use super::super::memory::walk_target::WalkTarget;
use super::super::memory::{MemoryStatus, types};
use super::OneShot;

const CLOSE_ENOUGH_TO_START_RIDING_DIST: i32 = 1;

#[must_use]
pub fn create(speed_modifier: f32) -> OneShot {
    OneShot::new(
        "Mount",
        vec![
            (types::LOOK_TARGET.id(), MemoryStatus::Registered),
            (types::WALK_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::RIDE_TARGET.id(), MemoryStatus::ValuePresent),
        ],
        move |tick| {
            let mob_entity = tick.mob.get_entity();
            if mob_entity.has_vehicle() {
                return false;
            }
            let Some(ride_target) = tick.state.get(types::RIDE_TARGET).cloned() else {
                return false;
            };
            let close_sq =
                f64::from(CLOSE_ENOUGH_TO_START_RIDING_DIST * CLOSE_ENOUGH_TO_START_RIDING_DIST);
            if ride_target
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&mob_entity.pos.load())
                < close_sq
            {
                let passenger_id = mob_entity.entity_id;
                let world = tick.world.clone();
                tick.defer(move |_| {
                    if let Some(passenger) = world.get_entity_by_id(passenger_id) {
                        let resolved = match passenger.get_mob() {
                            Some(mob) => mob.resolve_ride_target(ride_target),
                            None => ride_target,
                        };
                        let _ = resolved
                            .get_entity()
                            .add_passenger(resolved.clone(), passenger);
                    }
                });
            } else {
                tick.state.set(
                    types::LOOK_TARGET,
                    Arc::new(EntityTracker::new(ride_target.clone(), true))
                        as Arc<dyn PositionTracker>,
                );
                tick.state.set(
                    types::WALK_TARGET,
                    WalkTarget::new(
                        Arc::new(EntityTracker::new(ride_target, false)),
                        speed_modifier,
                        0,
                    )
                    .with_exact_reach(f64::from(CLOSE_ENOUGH_TO_START_RIDING_DIST)),
                );
            }
            true
        },
    )
}
