use std::sync::atomic::AtomicI32;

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
        if !raider.has_active_raid() {
            return false;
        }
        let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
            return false;
        };

        let pos = mob.get_entity().block_pos.load();
        let world = mob.get_entity().world.load();
        {
            let raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(raid) = raids.get(raid_id) else {
                return false;
            };
            if raid.is_over() {
                return false;
            }
        }

        !world.is_village(&pos)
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
        let current_age = entity.tick_count.load(std::sync::atomic::Ordering::Relaxed);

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
        let next_recruit = self
            .recruitment_tick
            .load(std::sync::atomic::Ordering::Relaxed);
        if current_age >= next_recruit {
            self.recruitment_tick
                .store(current_age + 20, std::sync::atomic::Ordering::Relaxed);

            let bb = entity.bounding_box.load().expand(16.0, 16.0, 16.0);
            // `has_active_raid` locks the raids, so filter before taking the lock.
            let mut recruits = world.get_entities_at_box(&bb);
            recruits.retain(|cand| {
                cand.get_entity().entity_id != entity.entity_id
                    && cand
                        .get_mob()
                        .and_then(Mob::as_raider)
                        .is_some_and(|raider| !raider.has_active_raid() && raider.can_join_raid())
            });

            if !recruits.is_empty() {
                let mut raids = world
                    .raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(raid) = raids.get_mut(raid_id)
                    && raid.is_active()
                {
                    let wave = raid.get_groups_spawned();
                    for recruit in &recruits {
                        raid.join_raid(wave, recruit.get_entity().entity_uuid, recruit);
                    }
                    let update = raid.prepare_bossbar_update(&world);
                    drop(raids);
                    if let Some(update) = update {
                        update.apply(&world);
                    }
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
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::raider::Raider;
    use crate::entity::r#type::from_type;
    use crate::world::raid::Raid;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::{Difficulty, math::position::BlockPos};
    use uuid::Uuid;

    #[tokio::test]
    async fn recruits_count_in_the_current_wave() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let [member, recruit] = [0.5, 3.5].map(|x| {
            let vindicator = from_type(
                &EntityType::VINDICATOR,
                Vector3::new(x, 64.0, 0.5),
                &world,
                Uuid::new_v4(),
            );
            world.add_entity_silent(vindicator.clone());
            vindicator
        });
        let mut raid = Raid::new(1, BlockPos::new(0, 64, 0), Difficulty::Hard);
        raid.groups_spawned = 2;
        raid.join_raid(2, member.get_entity().entity_uuid, &member);
        world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raid_map
            .insert(1, raid);
        if let Some(raider) = recruit.get_mob().and_then(Mob::as_raider) {
            raider.set_can_join_raid(true);
        }

        if let Some(mob) = member.get_mob() {
            PathfindToRaidGoal::default().tick(mob);
        }

        {
            let raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let raid = raids.get(1).ok_or("raid is gone")?;
            assert!(raid.group_raider_map[&2].contains(&recruit.get_entity().entity_uuid));
            assert_eq!(raid.get_total_raiders_alive(), 2);
        };
        let recruit = recruit.get_mob().and_then(Mob::as_raider);
        assert_eq!(recruit.map(Raider::get_wave), Some(2));
        world.level.shutdown().await;
        Ok(())
    }
}
