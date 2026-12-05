use std::{
    collections::VecDeque,
    f64::consts::{FRAC_PI_2, PI},
    sync::atomic::Ordering,
};

use pumpkin_data::poi_type::PoiType;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::poi::Occupancy;

use crate::entity::{
    ai::{
        goal::{Controls, Goal},
        util::default_random_pos,
    },
    mob::Mob,
};

/// Visits unvisited homes during an active raid.
pub struct RaiderMoveThroughVillageGoal {
    speed_modifier: f64,
    home: BlockPos,
    visited: VecDeque<BlockPos>,
    stuck: bool,
}

impl RaiderMoveThroughVillageGoal {
    const DISTANCE_TO_POI: f64 = 1.0;

    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self {
            speed_modifier,
            home: BlockPos::new(0, 0, 0),
            visited: VecDeque::new(),
            stuck: false,
        }
    }

    fn close_to_home(&self, mob: &dyn Mob, radius: f64) -> bool {
        let pos = mob.get_entity().pos.load();
        self.home.dist_to_center_sqr(pos.x, pos.y, pos.z) < radius * radius
    }

    fn move_to(&self, mob: &dyn Mob, destination: Vector3<f64>) {
        let steered = mob.get_mob_entity().steered();
        let living = &steered.mob_entity().living_entity;
        let mut nav = steered.navigator();
        let path = nav.create_path(living, destination, 1);
        nav.move_to_path(path, self.speed_modifier, living);
    }
}

impl Goal for RaiderMoveThroughVillageGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if self.visited.len() > 2 {
            self.visited.pop_front();
        }
        if !mob
            .as_raider()
            .is_some_and(|raider| raider.has_ongoing_raid())
        {
            return false;
        }
        let entity = mob.get_entity();
        let Some(home) = entity
            .world
            .load()
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_random(
                &|ty| ty == PoiType::Home,
                &|pos| !self.visited.contains(&pos),
                Occupancy::Any,
                entity.block_pos.load(),
                48,
                &mut mob.get_random(),
            )
        else {
            return false;
        };
        self.home = home;
        mob.get_mob_entity().get_target().is_none()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        !mob.get_mob_entity().steered().navigator().is_done()
            && mob.get_mob_entity().get_target().is_none()
            && !self.close_to_home(
                mob,
                f64::from(mob.get_entity().width()) + Self::DISTANCE_TO_POI,
            )
            && !self.stuck
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity()
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
        self.move_to(mob, self.home.0.to_f64());
        self.stuck = false;
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if self.close_to_home(mob, Self::DISTANCE_TO_POI) {
            self.visited.push_back(self.home);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if mob.get_mob_entity().steered().navigator().is_done() {
            let home = self.home.to_f64();
            let next = default_random_pos::get_pos_towards(mob, 16, 7, home, PI / 10.0)
                .or_else(|| default_random_pos::get_pos_towards(mob, 8, 7, home, FRAC_PI_2));
            if let Some(next) = next {
                self.move_to(mob, next);
            } else {
                self.stuck = true;
            }
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::{
            Entity, EntityBase,
            ai::test_support,
            mob::{pillager::PillagerEntity, raider::PathfindToRaidGoal},
        },
        world::{World, raid::Raid},
    };
    use pumpkin_data::{Block, entity::EntityType};
    use pumpkin_util::{Difficulty, math::vector2::Vector2};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::Arc;

    fn pillager_in_raid(world: &Arc<World>) -> Arc<PillagerEntity> {
        let pos = BlockPos::new(1, 64, 1);
        let pillager = PillagerEntity::new(Entity::new(
            world.clone(),
            pos.to_f64(),
            &EntityType::PILLAGER,
        ));
        let entity: Arc<dyn EntityBase> = pillager.clone();
        let mut raid = Raid::new(1, pos, Difficulty::Normal);
        raid.join_raid(1, entity.get_entity().entity_uuid, &entity);
        world.raids.lock().unwrap().raid_map.insert(1, raid);
        pillager
    }

    #[tokio::test]
    async fn pillager_prioritizes_the_raid_outside_the_village_and_visits_homes_inside() {
        let folder = tempfile::tempdir().unwrap();
        let world = test_support::world(&folder);
        let pillager = pillager_in_raid(&world);
        let mob = &pillager.mob_entity;
        let goals = &mob.goals_selector;
        let home = BlockPos::new(9, 64, 1);
        // An unclaimed home is a valid destination even outside a village.
        world
            .portal_poi
            .lock()
            .unwrap()
            .add_poi(home, PoiType::Home);
        assert!(!world.is_village(&home));
        assert!(RaiderMoveThroughVillageGoal::new(1.05).can_start(pillager.as_ref()));
        mob.server_ai_step(pillager.as_ref(), pillager.as_ref());
        assert!(goals.is_running::<PathfindToRaidGoal>());
        assert!(!goals.is_running::<RaiderMoveThroughVillageGoal>());

        assert!(world.portal_poi.lock().unwrap().acquire_ticket(&home));
        assert!(world.is_village(&home));
        mob.server_ai_step(pillager.as_ref(), pillager.as_ref());
        assert!(!goals.is_running::<PathfindToRaidGoal>());
        assert!(goals.is_running::<RaiderMoveThroughVillageGoal>());
        world.level.shutdown().await;
    }

    #[tokio::test]
    async fn home_selection_navigation_and_visit_history() {
        let folder = tempfile::tempdir().unwrap();
        let world = test_support::world(&folder);
        let pillager = pillager_in_raid(&world);
        let mob = pillager.as_ref();
        let entity = mob.get_entity();
        let mut goal = RaiderMoveThroughVillageGoal::new(1.05);
        let home = BlockPos::new(9, 64, 1);
        {
            let mut pois = world.portal_poi.lock().unwrap();
            pois.add_poi(BlockPos::new(4, 64, 2), PoiType::Meeting);
            pois.add_poi(BlockPos::new(50, 64, 1), PoiType::Home);
        }
        assert!(!goal.can_start(mob));
        world
            .portal_poi
            .lock()
            .unwrap()
            .remove(&BlockPos::new(50, 64, 1));
        world
            .portal_poi
            .lock()
            .unwrap()
            .add_poi(home, PoiType::Home);
        assert!(goal.can_start(mob));
        assert_eq!(goal.home, home);

        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        for x in 0..=11 {
            for z in 0..=3 {
                world.set_block_state(
                    &BlockPos::new(x, 63, z),
                    Block::STONE.default_state.id,
                    BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
        }
        entity.on_ground.store(true, Ordering::Relaxed);
        mob.mob_entity
            .living_entity
            .no_action_time
            .store(99, Ordering::Relaxed);
        goal.start(mob);
        assert_eq!(
            mob.mob_entity
                .living_entity
                .no_action_time
                .load(Ordering::Relaxed),
            0
        );
        assert!(goal.should_continue(mob));
        let center = home.to_centered_f64();
        entity.set_pos(center + Vector3::new(1.5, 0.0, 0.0));
        assert!(!goal.should_continue(mob));
        goal.stop(mob);
        assert!(goal.visited.is_empty());
        entity.set_pos(center);
        goal.stop(mob);
        assert_eq!(goal.visited.front(), Some(&home));
        assert!(!goal.can_start(mob));
        goal.visited.push_back(BlockPos::new(5, 64, 1));
        goal.visited.push_back(BlockPos::new(6, 64, 1));
        assert!(goal.can_start(mob));
        assert_eq!(goal.visited.len(), 2);
        world.level.shutdown().await;
    }
}
