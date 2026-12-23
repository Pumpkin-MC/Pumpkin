use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use super::super::memory::{MemoryModuleType, MemoryStatus, types};
use super::{OneShot, utils};
use crate::entity::mob::Mob;

fn get_nearby_pos(mob: &dyn Mob, pos: BlockPos) -> BlockPos {
    let mut rng = mob.get_random();
    let dx = rng.random_range(-1..=1);
    let dz = rng.random_range(-1..=1);
    BlockPos::new(pos.0.x + dx, pos.0.y, pos.0.z + dz)
}

#[must_use]
pub fn create(
    memory: MemoryModuleType<BlockPos>,
    close_enough_dist: i32,
    speed_modifier: f32,
) -> OneShot {
    let max_dist_sq = close_enough_dist * close_enough_dist;
    OneShot::new(
        "GoToTargetLocation",
        vec![
            (memory.id(), MemoryStatus::ValuePresent),
            (types::ATTACK_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::WALK_TARGET.id(), MemoryStatus::ValueAbsent),
            (types::LOOK_TARGET.id(), MemoryStatus::Registered),
        ],
        move |tick| {
            let Some(&location) = tick.state.get(memory) else {
                return false;
            };
            let body_pos = tick.mob.get_entity().block_pos.load();
            if body_pos.squared_distance(&location) >= max_dist_sq {
                let target = get_nearby_pos(tick.mob, location);
                utils::set_walk_and_look_target_memories_to_block(
                    tick.state,
                    target,
                    speed_modifier,
                    close_enough_dist,
                );
            }
            true
        },
    )
}
