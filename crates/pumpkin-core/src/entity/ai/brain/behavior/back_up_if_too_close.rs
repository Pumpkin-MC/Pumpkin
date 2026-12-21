use pumpkin_util::math::rotate_if_necessary;

use super::super::memory::{MemoryStatus, types};
use super::{OneShot, utils};

#[must_use]
pub fn create(too_close_distance: i32, strafe_speed: f32) -> OneShot {
    let dist_sq = f64::from(too_close_distance * too_close_distance);
    OneShot::new(
        "BackUpIfTooClose",
        vec![
            (types::WALK_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::LOOK_TARGET.id(), MemoryStatus::Registered),
            (types::ATTACK_TARGET.id(), MemoryStatus::ValuePresent),
            (
                types::NEAREST_VISIBLE_LIVING_ENTITIES.id(),
                MemoryStatus::ValuePresent,
            ),
        ],
        move |tick| {
            let Some(target) = tick.state.get(types::ATTACK_TARGET).cloned() else {
                return false;
            };
            let mob_entity = tick.mob.get_mob_entity();
            let entity = &mob_entity.living_entity.entity;
            if target
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&entity.pos.load())
                >= dist_sq
                || !utils::entity_is_visible(&tick.visibility(), target.as_ref())
            {
                return false;
            }
            utils::look_at_entity(tick.state, target);
            mob_entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .strafe(-strafe_speed, 0.0);
            let yaw = rotate_if_necessary(entity.yaw.load(), entity.head_yaw.load(), 0.0);
            entity.yaw.store(yaw);
            true
        },
    )
}
