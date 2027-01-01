use std::sync::Weak;
use std::sync::atomic::Ordering;

use super::{Controls, Goal};

use crate::entity::EntityBase;
use crate::entity::mob::Mob;
use crate::entity::mob::creeper::CreeperEntity;

pub struct CreeperIgniteGoal {
    goal_control: Controls,
    creeper: Weak<CreeperEntity>,
    target: Option<Weak<dyn EntityBase>>,
}

impl CreeperIgniteGoal {
    #[must_use]
    pub const fn new(creeper: Weak<CreeperEntity>) -> Self {
        Self {
            goal_control: Controls::MOVE,
            creeper,
            target: None,
        }
    }
}

impl Goal for CreeperIgniteGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<super::GoalReach> {
        if running {
            return None;
        }
        let mut links = Vec::new();
        let mob_pos = mob.get_entity().pos.load();
        if let Some(target) = self.target.as_ref().and_then(Weak::upgrade) {
            links.push(target.get_entity().entity_id);
        }
        let mob_entity = mob.get_mob_entity();
        if let Some(target) = mob_entity.get_target() {
            let target_entity = target.get_entity();
            // Bail to conservative whenever the creeper could start priming this tick
            // (`can_start` checks `< 9.0`; 25.0 leaves margin for one tick of motion).
            if mob_pos.squared_distance_to_vec(&target_entity.pos.load()) <= 25.0 {
                return None;
            }
            let id = target_entity.entity_id;
            if !links.contains(&id) {
                links.push(id);
            }
        }
        // Vertical downward cliff scans (`allowed_fall_damage = health - 1.0`) are already
        // covered because `entity_islands::finish` expands `block_reads` vertically to `(-inf, +inf)`.
        Some(super::GoalReach {
            links,
            ..super::GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(creeper) = self.creeper.upgrade() else {
            return false;
        };
        if creeper.fuse_speed.load(Ordering::Relaxed) > 0 {
            return true;
        }

        let Some(target) = mob.get_mob_entity().get_target() else {
            return false;
        };
        target
            .get_living_entity()
            .is_some_and(|living| !living.is_dead_or_dying())
            && mob
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&target.get_entity().pos.load())
                < 9.0
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();
        self.target = mob
            .get_mob_entity()
            .get_target()
            .as_ref()
            .map(std::sync::Arc::downgrade);
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        self.target = None;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(creeper) = self.creeper.upgrade() else {
            return;
        };
        let Some(target) = self.target.as_ref().and_then(Weak::upgrade).filter(|t| {
            t.get_living_entity()
                .is_some_and(|living| !living.is_dead_or_dying())
        }) else {
            creeper.set_fuse_speed(-1);
            return;
        };

        let dist_sq = mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target.get_entity().pos.load());

        if dist_sq > 49.0 || !mob.has_line_of_sight(target.get_entity()) {
            creeper.set_fuse_speed(-1);
        } else {
            creeper.set_fuse_speed(1);
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        self.goal_control
    }
}
