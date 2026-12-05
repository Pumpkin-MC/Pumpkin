use std::sync::{Arc, Weak};

use pumpkin_data::{
    attributes::Attributes, data_component_impl::EquipmentSlot, entity::EntityType,
};
use rustc_hash::FxHashMap;

use super::{Raider, is_ominous_banner};
use crate::entity::{
    EntityBase,
    ai::{
        goal::{Controls, Goal},
        pathfinder::path::Path,
    },
    item::ItemEntity,
    living::LivingEntity,
    mob::Mob,
};
use crate::world::{World, raid::Raid};

#[derive(Default)]
pub struct ObtainRaidLeaderBannerGoal {
    unreachable_until: FxHashMap<i32, i64>,
    path: Option<Path>,
    banner: Option<Weak<dyn EntityBase>>,
}

fn wave_needs_leader(raid: &Raid, wave: i32, world: &World) -> bool {
    raid.is_active()
        && !raid.is_over()
        && !raid
            .group_to_leader_map
            .get(&wave)
            .and_then(|uuid| world.get_entity_by_uuid(*uuid))
            .is_some_and(|leader| {
                leader
                    .get_living_entity()
                    .is_some_and(LivingEntity::is_alive)
            })
}

fn can_pick_up_banner(raider: &dyn Raider) -> bool {
    let Some(id) = raider.get_raider_data().raid_id.load() else {
        return false;
    };
    if !raider.can_be_leader() {
        return false;
    }
    let living = &raider.get_mob_entity().living_entity;
    let head = living
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::HEAD);
    if is_ominous_banner(&head) {
        return false;
    }
    let world = living.entity.world.load();
    let raids = world
        .raids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    raids
        .get(id)
        .is_some_and(|raid| wave_needs_leader(raid, raider.get_wave(), &world))
}

fn pick_up_banner(raider: &dyn Raider, item: &ItemEntity) {
    let mob = raider.get_mob_entity();
    let living = &mob.living_entity;
    let world = living.entity.world.load();
    let banner = living
        .pick_up_from(item, 1, |stack| {
            let id = raider.get_raider_data().raid_id.load()?;
            let wave = raider.get_wave();
            let mut raids = world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let raid = raids.get_mut(id)?;
            if !is_ominous_banner(stack) || !wave_needs_leader(raid, wave, &world) {
                return None;
            }
            // Claim this wave while the item stack is locked, after the pickup event.
            raid.group_to_leader_map
                .insert(wave, living.entity.entity_uuid);
            Some(stack.split(1))
        })
        .flatten();
    if let Some(banner) = banner {
        let slot = &EquipmentSlot::HEAD;
        let old = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot);
        if !old.is_empty() && (rand::random::<f32>() - 0.1).max(0.0) < mob.drop_chance(slot) {
            living.entity.spawn_at_location(old);
        }
        mob.set_item_slot_and_drop_when_killed(slot, banner);
        raider.set_patrol_leader(true);
    }
}

impl Goal for ObtainRaidLeaderBannerGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        if !mob.as_raider().is_some_and(can_pick_up_banner) {
            return false;
        }
        let living = &mob.get_mob_entity().living_entity;
        let world = living.entity.world.load();
        let range = living.get_attribute_value(&Attributes::FOLLOW_RANGE);
        let area = living.entity.bounding_box.load().expand(range, 8.0, range);
        let now = world.get_world_age();
        let mut unreachable = FxHashMap::default();
        for candidate in world.get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM)
        {
            let Some(item) = candidate.get_item_entity() else {
                continue;
            };
            if item.get_pickup_delay() > 0
                || item.get_entity().is_removed()
                || !is_ominous_banner(
                    &item
                        .get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
            {
                continue;
            }
            let id = item.get_entity().entity_id;
            if let Some(&until) = self.unreachable_until.get(&id)
                && now < until
            {
                unreachable.insert(id, until);
                continue;
            }
            let steered = mob.get_mob_entity().steered();
            let path = steered.navigator().create_path(
                &steered.mob_entity().living_entity,
                item.get_entity().pos.load(),
                1,
            );
            if let Some(path) = path.filter(Path::can_reach) {
                self.path = Some(path);
                self.banner = Some(Arc::downgrade(&candidate));
                return true;
            }
            unreachable.insert(id, now + 600);
        }
        self.unreachable_until = unreachable;
        false
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.banner
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|banner| !banner.get_entity().is_removed())
            && !mob.get_mob_entity().steered().navigator().is_done()
            && mob.as_raider().is_some_and(can_pick_up_banner)
    }

    fn start(&mut self, mob: &dyn Mob) {
        let steered = mob.get_mob_entity().steered();
        steered.navigator().move_to_path(
            self.path.take(),
            1.15,
            &steered.mob_entity().living_entity,
        );
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if let Some(banner) = self.banner.as_ref().and_then(Weak::upgrade)
            && banner
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&mob.get_entity().pos.load())
                < 1.414f64.powi(2)
            && let Some(raider) = mob.as_raider()
            && let Some(item) = banner.get_item_entity()
        {
            pick_up_banner(raider, item);
        }
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        self.path = None;
        self.banner = None;
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity,
        ai::test_support,
        mob::{
            illusioner::IllusionerEntity, patrol::PatrollingMonster, raider::create_ominous_banner,
        },
    };
    use crate::world::raid::RaidStatus;
    use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
    use pumpkin_util::{
        Difficulty,
        math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    };
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::atomic::Ordering::Relaxed;

    #[tokio::test]
    async fn illusioner_raid_membership_tracks_celebration_eviction_and_stop()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = Vector3::new(5.0, 64.0, 5.0);
        let mob = IllusionerEntity::new(Entity::new(world.clone(), pos, &EntityType::ILLUSIONER));
        let entity: Arc<dyn EntityBase> = mob.clone();
        world.spawn_entity(entity.clone());
        let uuid = entity.get_entity().entity_uuid;
        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        raid.join_raid(2, uuid, &entity);
        raid.join_raid(2, uuid, &entity);
        assert_eq!(
            raid.total_health,
            mob.mob_entity.living_entity.health.load()
        );
        raid.group_to_leader_map.insert(2, uuid);
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .raid_map
            .insert(1, raid);
        assert!(mob.has_active_raid() && mob.has_ongoing_raid());
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .get_mut(1)
            .ok_or("missing raid")?
            .status = RaidStatus::Victory;
        assert!(mob.has_active_raid() && !mob.has_ongoing_raid());

        mob.get_entity().set_pos(Vector3::new(118.0, 64.0, 5.0));
        let raid_id_after_stop = {
            let mut raids = world.raids.lock().map_err(|e| e.to_string())?;
            let raid = raids.get_mut(1).ok_or("missing raid")?;
            raid.update_living_raiders(&world);
            assert!(!raid.group_to_leader_map.contains_key(&2));
            assert!(!raid.group_raider_map[&2].contains(&uuid));
            assert_eq!(mob.get_raider_data().raid_id.load(), None);
            raid.join_raid(2, uuid, &entity);
            raid.stop(&world);
            mob.get_raider_data().raid_id.load()
        };
        assert_eq!(raid_id_after_stop, None);
        assert!(!mob.has_active_raid());
        // A saved raider can be loaded after its raid has already been removed.
        mob.get_raider_data().raid_id.store(Some(99));
        assert!(!mob.has_active_raid() && !mob.has_ongoing_raid());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn illusioner_seeks_only_the_eligible_banner_for_its_wave()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        for x in 3..=7 {
            for z in 3..=7 {
                world.set_block_state(
                    &BlockPos::new(x, 63, z),
                    Block::STONE.default_state.id,
                    BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
                );
            }
        }
        let pos = Vector3::new(5.5, 64.0, 5.5);
        let mob = IllusionerEntity::new(Entity::new(world.clone(), pos, &EntityType::ILLUSIONER));
        mob.get_entity().on_ground.store(true, Relaxed);
        world.spawn_entity(mob.clone());
        let drop_item = |stack| {
            let item = Arc::new(ItemEntity::new(
                Entity::new(world.clone(), pos, &EntityType::ITEM),
                stack,
            ));
            item.set_pickup_delay(0);
            world.spawn_entity(item.clone());
            item
        };
        let stone = drop_item(ItemStack::new(1, &Item::STONE));
        let white = drop_item(ItemStack::new(1, &Item::WHITE_BANNER));
        let banner = drop_item(create_ominous_banner());
        let mut goal = ObtainRaidLeaderBannerGoal::default();
        assert!(
            !goal.can_start(mob.as_ref()),
            "ordinary combat must not claim dropped items"
        );

        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        let entity: Arc<dyn EntityBase> = mob.clone();
        raid.join_raid(2, mob.get_entity().entity_uuid, &entity);
        raid.status = RaidStatus::Victory;
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .raid_map
            .insert(1, raid);
        assert!(!goal.can_start(mob.as_ref()), "the raid has ended");
        {
            let mut raids = world.raids.lock().map_err(|e| e.to_string())?;
            let raid = raids.get_mut(1).ok_or("missing raid")?;
            raid.status = RaidStatus::Ongoing;
            raid.group_to_leader_map
                .insert(2, mob.get_entity().entity_uuid)
        };
        assert!(
            !goal.can_start(mob.as_ref()),
            "wave already has a living leader"
        );
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .get_mut(1)
            .ok_or("missing raid")?
            .group_to_leader_map
            .remove(&2);
        banner.set_pickup_delay(10);
        assert!(
            !goal.can_start(mob.as_ref()),
            "pickup delay or a plain white banner was ignored"
        );
        banner.set_pickup_delay(0);
        assert!(goal.can_start(mob.as_ref()));
        goal.start(mob.as_ref());
        goal.tick(mob.as_ref());
        assert!(banner.get_entity().is_removed());
        assert!(!stone.get_entity().is_removed() && !white.get_entity().is_removed());
        assert!(mob.is_patrol_leader());
        assert_eq!(
            world
                .raids
                .lock()
                .map_err(|e| e.to_string())?
                .get(1)
                .ok_or("missing raid")?
                .group_to_leader_map
                .get(&2),
            Some(&mob.get_entity().entity_uuid)
        );
        assert!(is_ominous_banner(
            &mob.mob_entity
                .living_entity
                .entity_equipment
                .lock()
                .map_err(|e| e.to_string())?
                .get(&EquipmentSlot::HEAD)
        ));
        assert!(mob.mob_entity.drop_chance(&EquipmentSlot::HEAD) > 1.0);
        world.level.shutdown().await;
        Ok(())
    }
}
