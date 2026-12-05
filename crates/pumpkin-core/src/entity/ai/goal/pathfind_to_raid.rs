use std::sync::atomic::{AtomicI32, Ordering};

use pumpkin_util::math::vector3::Vector3;

use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::util::default_random_pos;
use crate::entity::mob::Mob;

pub struct PathfindToRaidGoal {
    recruitment_tick: AtomicI32,
    speed_modifier: f64,
}

impl Default for PathfindToRaidGoal {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl PathfindToRaidGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self {
            recruitment_tick: AtomicI32::new(0),
            speed_modifier,
        }
    }
}

impl PathfindToRaidGoal {
    /// An active raid that is still running, with the raider outside a village.
    fn raid_is_calling(mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        let entity = mob.get_entity();
        raider.has_ongoing_raid() && !entity.world.load().is_village(&entity.block_pos.load())
    }
}

impl Goal for PathfindToRaidGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity().get_target().is_none()
            && !mob.get_entity().has_passengers()
            && Self::raid_is_calling(mob)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        // Keep pathing to the raid even once a target appears.
        Self::raid_is_calling(mob)
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(raider) = mob.as_raider() else {
            return;
        };

        let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
            return;
        };

        let entity = mob.get_entity();
        let world = entity.world.load();
        let current_age = entity.tick_count.load(Ordering::Relaxed);

        let raid_center = {
            let raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(raid) = raids.get(raid_id) else {
                return;
            };
            if raid.is_over() {
                return;
            }
            raid.center
        };

        // Periodic recruitment of nearby raiders
        let next_recruit = self.recruitment_tick.load(Ordering::Relaxed);
        if current_age > next_recruit {
            self.recruitment_tick
                .store(current_age + 20, Ordering::Relaxed);

            let bb = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
            let nearby = world.get_entities_at_box(&bb);

            let mut raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for candidate in nearby {
                let Some(raider) = candidate.get_mob().and_then(Mob::as_raider) else {
                    continue;
                };
                let already_in_raid = raider
                    .get_raider_data()
                    .raid_id
                    .load()
                    .and_then(|id| raids.get(id))
                    .is_some_and(crate::world::raid::Raid::is_active);
                if !already_in_raid
                    && raider.eligible_to_join_raid()
                    && let Some(raid) = raids.get_mut(raid_id)
                {
                    raid.join_raid(
                        raid.get_groups_spawned(),
                        candidate.get_entity().entity_uuid,
                        &candidate,
                    );
                }
            }
        }

        // Pathfind towards raid center if idle
        let is_idle = mob.is_navigator_idle();

        if is_idle {
            let raid_center = Vector3::new(
                f64::from(raid_center.0.x) + 0.5,
                f64::from(raid_center.0.y),
                f64::from(raid_center.0.z) + 0.5,
            );
            if let Some(dest) = default_random_pos::get_pos_towards(
                mob,
                15,
                4,
                raid_center,
                std::f64::consts::FRAC_PI_2,
            ) {
                mob.get_mob_entity()
                    .steered()
                    .navigator()
                    .set_progress(NavigatorGoal::new(
                        mob.get_entity().pos.load(),
                        dest,
                        self.speed_modifier,
                    ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity, EntityBase,
        ai::test_support,
        mob::{pillager::PillagerEntity, raider::Raider},
    };
    use crate::world::raid::Raid;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::{Difficulty, math::position::BlockPos};
    use std::sync::Arc;

    #[tokio::test]
    async fn isolated_raider_joins_the_closest_raid_on_the_world_clock()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::{illusioner::IllusionerEntity, spawn::EntitySpawnReason};
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let mob = IllusionerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ILLUSIONER,
        ));
        mob.finalize_spawn(&world, EntitySpawnReason::Command, None);
        world.spawn_entity(mob.clone());
        {
            let mut raids = world.raids.lock().map_err(|e| e.to_string())?;
            for (id, distance) in [(1, 90), (2, 40)] {
                let mut raid = Raid::new(id, BlockPos::new(distance, 64, 0), Difficulty::Normal);
                raid.groups_spawned = 3;
                raids.raid_map.insert(id, raid);
            }
        }
        world
            .level_time
            .lock()
            .map_err(|e| e.to_string())?
            .world_age = 19;
        let idle = &mob.mob_entity.living_entity.no_action_time;
        idle.store(2398, Ordering::Relaxed);
        mob.before_mob_ai_step();
        assert_eq!(idle.load(Ordering::Relaxed), 2400);
        assert_eq!(mob.get_raider_data().raid_id.load(), None);
        world
            .level_time
            .lock()
            .map_err(|e| e.to_string())?
            .world_age = 20;
        mob.before_mob_ai_step();
        assert_eq!(mob.get_raider_data().raid_id.load(), Some(2));
        assert_eq!(mob.get_wave(), 3);
        assert_eq!(idle.load(Ordering::Relaxed), 2402);
        mob.mob_entity.server_ai_step(mob.as_ref(), mob.as_ref());
        assert_eq!(idle.load(Ordering::Relaxed), 2403);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn recruits_only_living_eligible_raiders_within_vanilla_idle_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let spawn = || {
            let mob = PillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::PILLAGER));
            mob.set_can_join_raid(true);
            world.spawn_entity(mob.clone());
            mob
        };
        let recruiter = spawn();
        let eligible = spawn();
        let idle = spawn();
        let dead = spawn();
        eligible
            .mob_entity
            .living_entity
            .no_action_time
            .store(2400, Ordering::Relaxed);
        idle.mob_entity
            .living_entity
            .no_action_time
            .store(2401, Ordering::Relaxed);
        dead.mob_entity.living_entity.health.store(0.0);
        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        let member: Arc<dyn EntityBase> = recruiter.clone();
        raid.join_raid(0, member.get_entity().entity_uuid, &member);
        world.raids.lock().unwrap().raid_map.insert(1, raid);
        recruiter
            .get_entity()
            .tick_count
            .store(1, Ordering::Relaxed);
        PathfindToRaidGoal::default().tick(recruiter.as_ref());
        assert!(eligible.has_active_raid());
        assert!(!idle.has_active_raid());
        assert!(!dead.has_active_raid());
        assert_eq!(
            world
                .raids
                .lock()
                .unwrap()
                .get(1)
                .unwrap()
                .get_total_raiders_alive(),
            2
        );
        world.level.shutdown().await;
        Ok(())
    }
}
