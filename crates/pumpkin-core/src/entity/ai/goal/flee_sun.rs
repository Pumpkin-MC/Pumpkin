use pumpkin_data::data_component_impl::EquipmentSlot;

use super::{Controls, Goal, GoalReach};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::mob::Mob;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

/// Vanilla `FleeSunGoal`: a burning mob with a bare head walks to a nearby shaded spot.
pub struct FleeSunGoal {
    goal_control: Controls,
    speed_modifier: f64,
    wanted_x: f64,
    wanted_y: f64,
    wanted_z: f64,
}

impl FleeSunGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self {
            goal_control: Controls::MOVE,
            speed_modifier,
            wanted_x: 0.0,
            wanted_y: 0.0,
            wanted_z: 0.0,
        }
    }

    /// Vanilla `getHidePos`: a shaded spot the mob prefers to stand on.
    fn find_hide_pos(mob: &dyn Mob) -> Option<Vector3<f64>> {
        let mob_pos = mob.get_entity().block_pos.load();
        let world = mob.get_entity().world.load();

        for _ in 0..10 {
            let (offset_x, offset_y, offset_z) = {
                let mut rng = mob.get_random();
                (
                    rng.random_range(0..20) - 10,
                    rng.random_range(0..6) - 3,
                    rng.random_range(0..20) - 10,
                )
            };
            let check_pos = BlockPos::new(
                mob_pos.0.x + offset_x,
                mob_pos.0.y + offset_y,
                mob_pos.0.z + offset_z,
            );

            if !world.can_see_sky(&check_pos) && mob.get_walk_target_value(&check_pos) < 0.0 {
                return Some(Vector3::new(
                    f64::from(check_pos.0.x) + 0.5,
                    f64::from(check_pos.0.y),
                    f64::from(check_pos.0.z) + 0.5,
                ));
            }
        }

        None
    }
}

impl Goal for FleeSunGoal {
    fn tick_reach(&self, _mob: &dyn Mob, _running: bool) -> Option<GoalReach> {
        Some(GoalReach {
            speed: self.speed_modifier,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let entity = mob.get_entity();
        let world = entity.world.load();
        if mob.get_mob_entity().get_target().is_some()
            || !world.is_bright_outside()
            || !entity.is_on_fire()
            || !world.can_see_sky(&entity.block_pos.load())
            || !mob
                .get_mob_entity()
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .is_empty()
        {
            return false;
        }

        if let Some(pos) = Self::find_hide_pos(mob) {
            self.wanted_x = pos.x;
            self.wanted_y = pos.y;
            self.wanted_z = pos.z;
            true
        } else {
            false
        }
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let is_idle = mob.is_navigator_idle();
        !is_idle
    }

    fn start(&mut self, mob: &dyn Mob) {
        let mob_pos = mob.get_entity().pos.load();
        let steered = mob.get_mob_entity().steered();
        let mut navigator = steered.navigator();
        navigator.set_progress(NavigatorGoal::new(
            mob_pos,
            Vector3::new(self.wanted_x, self.wanted_y, self.wanted_z),
            self.speed_modifier,
        ));
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
