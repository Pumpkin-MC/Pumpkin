use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkHeightmapType;
use pumpkin_world::poi::SectionPos;
use rand::RngExt;

use super::{Controls, Goal, GoalReach, to_goal_ticks};
use crate::entity::ai::util::land_random_pos;
use crate::entity::mob::Mob;

const DISTANCE_THRESHOLD: f64 = 10.0;
const VILLAGE_SECTION_DISTANCE: i32 = 6;
const STROLL_SPEED: f64 = 1.0;

/// Mirrors vanilla `net.minecraft.world.entity.ai.goal.StrollThroughVillageGoal`.
pub struct StrollThroughVillageGoal {
    goal_control: Controls,
    interval: i32,
    wanted_pos: Option<BlockPos>,
}

impl StrollThroughVillageGoal {
    #[must_use]
    pub const fn new(interval: i32) -> Self {
        Self {
            goal_control: Controls::MOVE,
            interval: to_goal_ticks(interval),
            wanted_pos: None,
        }
    }

    fn try_move_to_block(mob: &dyn Mob, target: BlockPos) -> bool {
        let steered = mob.get_mob_entity().steered();
        let living = &steered.mob_entity().living_entity;
        let mut navigator = steered.navigator();
        let dest = Vector3::new(
            f64::from(target.0.x),
            f64::from(target.0.y),
            f64::from(target.0.z),
        );
        let Some(path) = navigator.create_path(living, dest, 0) else {
            return false;
        };
        navigator.move_to_path(Some(path), STROLL_SPEED, living)
    }

    fn move_randomly(mob: &dyn Mob) {
        let entity = mob.get_entity();
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        let mut rng = mob.get_random();
        let target_x = pos.0.x - 8 + rng.random_range(0..16);
        let target_z = pos.0.z - 8 + rng.random_range(0..16);
        let target_y = world.get_heightmap_height(
            ChunkHeightmapType::MotionBlockingNoLeaves,
            target_x,
            target_z,
        ) + 1;
        let _ = Self::try_move_to_block(mob, BlockPos::new(target_x, target_y, target_z));
    }
}

impl Goal for StrollThroughVillageGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let world = mob.get_entity().world.load();
        let active =
            running || (mob.get_controlling_passenger().is_none() && !world.is_bright_outside());
        Some(GoalReach {
            speed: if active { STROLL_SPEED } else { 0.0 },
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if mob.get_controlling_passenger().is_some() {
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load();
        if world.is_bright_outside() {
            return false;
        }
        if mob.get_random().random_range(0..self.interval.max(1)) != 0 {
            return false;
        }
        let pos = entity.block_pos.load();
        if !world.is_close_to_village(&pos, VILLAGE_SECTION_DISTANCE) {
            return false;
        }
        let land_pos = land_random_pos::get_pos_weighted(mob, 15, 7, |candidate| {
            -f64::from(world.sections_to_village(SectionPos::of(&candidate)))
        });
        self.wanted_pos = land_pos.map(BlockPos::floored_v);
        self.wanted_pos.is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(wanted) = self.wanted_pos else {
            return false;
        };
        let navigator = mob.get_mob_entity().steered();
        let nav = navigator.navigator();
        !nav.is_idle() && nav.get_target_pos() == Some(wanted)
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(wanted) = self.wanted_pos else {
            return;
        };
        if !mob.is_navigator_idle() {
            return;
        }
        let entity = mob.get_entity();
        let self_pos = entity.pos.load();
        if self_pos.squared_distance_to_vec(&wanted.to_centered_f64())
            >= DISTANCE_THRESHOLD * DISTANCE_THRESHOLD
        {
            let mut long_distance_target = Vector3::new(
                f64::from(wanted.0.x) + 0.5,
                f64::from(wanted.0.y),
                f64::from(wanted.0.z) + 0.5,
            );
            let distance = self_pos - long_distance_target;
            long_distance_target = distance * 0.4 + long_distance_target;
            let direction = long_distance_target - self_pos;
            let step = if direction.length_squared() > 1.0e-10 {
                direction.normalize() * DISTANCE_THRESHOLD
            } else {
                Vector3::default()
            };
            let move_target = BlockPos::floored_v(step + self_pos);
            let world = entity.world.load();
            let path_target = BlockPos::new(
                move_target.0.x,
                world.get_heightmap_height(
                    ChunkHeightmapType::MotionBlockingNoLeaves,
                    move_target.0.x,
                    move_target.0.z,
                ) + 1,
                move_target.0.z,
            );
            if !Self::try_move_to_block(mob, path_target) {
                Self::move_randomly(mob);
            }
        }
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
