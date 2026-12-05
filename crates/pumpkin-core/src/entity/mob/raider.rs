use rand::RngExt;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
pub use pumpkin_data::item_stack::ominous_banner::{create_ominous_banner, is_ominous_banner};
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;

use crate::entity::ai::behavior::fleeing::Flee;
use crate::entity::ai::goal::goal_selector::GoalSelector;
use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::goal::{Controls, Goal, to_goal_ticks};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::mob::Mob;
use crate::entity::mob::patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster};
use crate::world::World;
use crate::world::raid::Raid;

#[must_use]
pub fn is_raider(entity_type: &'static EntityType) -> bool {
    entity_type.has_tag(&tag::EntityType::MINECRAFT_RAIDERS)
}

/// Vanilla `HurtByTargetGoal(this, Raider.class).setAlertOthers()`.
#[must_use]
pub fn revenge_goal() -> Box<RevengeGoal> {
    Box::new(RevengeGoal::new(true).ignoring(is_raider).alerting_others())
}

/// Illagers keep 8 blocks from a creaking.
#[must_use]
pub const fn flee_creaking(priority: u8, walk_speed: f64, sprint_speed: f64) -> Flee {
    Flee::new(
        priority,
        TargetMatch::Type(&EntityType::CREAKING),
        8.0,
        walk_speed,
        sprint_speed,
    )
}

pub struct RaiderData {
    pub patrol_data: PatrolData,
    pub wave: AtomicI32,
    pub can_join_raid: AtomicBool,
    pub ticks_outside_raid: AtomicI32,
    pub is_celebrating: AtomicBool,
    pub raid_id: AtomicCell<Option<i32>>,
}

impl Default for RaiderData {
    fn default() -> Self {
        Self {
            patrol_data: PatrolData::default(),
            wave: AtomicI32::new(0),
            can_join_raid: AtomicBool::new(false),
            ticks_outside_raid: AtomicI32::new(0),
            is_celebrating: AtomicBool::new(false),
            raid_id: AtomicCell::new(None),
        }
    }
}

pub trait Raider: PatrollingMonster {
    fn get_raider_data(&self) -> &RaiderData;

    fn can_join_raid(&self) -> bool {
        self.get_raider_data().can_join_raid.load(Ordering::Relaxed)
    }

    fn set_can_join_raid(&self, can_join: bool) {
        self.get_raider_data()
            .can_join_raid
            .store(can_join, Ordering::Relaxed);
    }

    fn eligible_to_join_raid(&self) -> bool {
        let living = &self.get_mob_entity().living_entity;
        self.can_join_raid()
            && living.is_alive()
            && living.no_action_time.load(Ordering::Relaxed) <= 2400
    }

    /// Raid.updateRaiders samples once every 20 active ticks.
    fn idled_outside_raid(&self, world: &World) -> bool {
        let living = &self.get_mob_entity().living_entity;
        if living.entity.tick_count.load(Ordering::Relaxed) <= 600 {
            return false;
        }
        let outside = &self.get_raider_data().ticks_outside_raid;
        if living.no_action_time.load(Ordering::Relaxed) > 2400
            && !world.is_village(&living.entity.block_pos.load())
        {
            outside.fetch_add(1, Ordering::Relaxed);
        }
        outside.load(Ordering::Relaxed) >= 30
    }

    /// Vanilla Raider.aiStep, before the normal mob AI increments the idle timer.
    fn tick_raid_membership(&self) {
        let mob = self.get_mob_entity();
        if !self.can_join_raid() || !mob.living_entity.is_alive() {
            return;
        }
        if self.has_current_raid() {
            if mob.get_target().as_ref().is_some_and(|target| {
                let ty = target.get_entity().entity_type;
                ty == &EntityType::PLAYER || ty == &EntityType::IRON_GOLEM
            }) {
                mob.living_entity.no_action_time.store(0, Ordering::Relaxed);
            }
            return;
        }
        let entity = self.get_entity();
        let world = entity.world.load();
        if world.get_world_age() % 20 != 0 || !self.eligible_to_join_raid() {
            return;
        }
        let mut raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self
            .get_raider_data()
            .raid_id
            .load()
            .is_some_and(|id| raids.get(id).is_some())
        {
            return;
        }
        if let Some(raid) = raids.get_raid_at_mut(&entity.block_pos.load())
            && let Some(member) = world.get_entity_by_uuid(entity.entity_uuid)
        {
            raid.join_raid(raid.get_groups_spawned(), entity.entity_uuid, &member);
        }
    }

    fn get_wave(&self) -> i32 {
        self.get_raider_data().wave.load(Ordering::Relaxed)
    }

    fn set_wave(&self, wave: i32) {
        self.get_raider_data().wave.store(wave, Ordering::Relaxed);
    }

    fn is_celebrating(&self) -> bool {
        self.get_raider_data()
            .is_celebrating
            .load(Ordering::Relaxed)
    }

    fn set_celebrating(&self, celebrating: bool) {
        self.get_raider_data()
            .is_celebrating
            .store(celebrating, Ordering::Relaxed);
        let entity = &self.get_mob_entity().living_entity.entity;
        entity.set_synced_data(tracked_data::pillager::IS_CELEBRATING, celebrating);
    }

    fn current_raid_matches(&self, predicate: fn(&Raid) -> bool) -> bool {
        let Some(id) = self.get_raider_data().raid_id.load() else {
            return false;
        };
        let world = self.get_entity().world.load();
        world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .is_some_and(predicate)
    }

    fn has_current_raid(&self) -> bool {
        let Some(id) = self.get_raider_data().raid_id.load() else {
            return false;
        };
        self.get_entity()
            .world
            .load()
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_current_raid(id)
    }

    fn has_active_raid(&self) -> bool {
        self.current_raid_matches(Raid::is_active)
    }

    fn has_ongoing_raid(&self) -> bool {
        self.current_raid_matches(|raid| raid.is_active() && !raid.is_over())
    }

    fn is_captain(&self) -> bool {
        self.is_patrol_leader()
            && is_ominous_banner(
                &self
                    .get_mob_entity()
                    .living_entity
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&EquipmentSlot::HEAD),
            )
    }

    fn get_celebrate_sound(&self) -> Sound;

    fn apply_raid_buffs(&self, _wave: i32, _is_captain: bool) {}

    fn write_raider_nbt(&self, nbt: &mut NbtCompound) {
        self.write_patrol_nbt(nbt);
        let data = self.get_raider_data();
        nbt.put_int("Wave", data.wave.load(Ordering::Relaxed));
        nbt.put_bool("CanJoinRaid", data.can_join_raid.load(Ordering::Relaxed));
        if let Some(raid_id) = data.raid_id.load() {
            nbt.put_int("RaidId", raid_id);
        }
    }

    fn read_raider_nbt(&self, nbt: &NbtCompound) {
        self.read_patrol_nbt(nbt);
        let data = self.get_raider_data();
        if let Some(wave) = nbt.get_int("Wave") {
            data.wave.store(wave, Ordering::Relaxed);
        }
        if let Some(can_join) = nbt.get_bool("CanJoinRaid") {
            data.can_join_raid.store(can_join, Ordering::Relaxed);
        }
        if let Some(raid_id) = nbt.get_int("RaidId") {
            data.raid_id.store(Some(raid_id));
        }
    }
}

/// Goal for raiders holding ground during patrols when spotting distant targets, alerting nearby raiders.
pub struct HoldGroundAttackGoal {
    hostile_radius_sqr: f64,
}

impl HoldGroundAttackGoal {
    #[must_use]
    pub fn new(hostile_radius: f32) -> Self {
        Self {
            hostile_radius_sqr: f64::from(hostile_radius * hostile_radius),
        }
    }
}

impl Goal for HoldGroundAttackGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if raider.has_active_raid() || !raider.is_patrolling() {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        target.is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let target = mob.get_mob_entity().get_target().clone();
        target.is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();

        let target = mob.get_mob_entity().get_target().clone();
        if let Some(target) = target {
            let entity = mob.get_entity();
            let world = entity.world.load();
            let bb = entity.bounding_box.load().expand(8.0, 8.0, 8.0);
            let nearby = world.get_entities_at_box(&bb);

            for cand in nearby {
                if cand.get_entity().entity_id != entity.entity_id
                    && let Some(cand_mob) = cand.get_mob()
                    && cand_mob.as_raider().is_some()
                {
                    cand_mob.get_mob_entity().set_target(Some(target.clone()));
                }
            }
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let target = mob.get_mob_entity().get_target().clone();
        if let Some(target) = target {
            let mob_pos = mob.get_entity().pos.load();
            let target_pos = target.get_entity().pos.load();
            let dist_sq = mob_pos.squared_distance_to_vec(&target_pos);

            if dist_sq > self.hostile_radius_sqr {
                mob.get_mob_entity()
                    .look_control
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .look_at_entity_with_range(&target, 30.0, 30.0);
            }
        }
    }
}

mod obtain_raid_leader_banner;
pub use obtain_raid_leader_banner::ObtainRaidLeaderBannerGoal;

/// Goal for raiders celebrating victory.
pub struct RaiderCelebrationGoal;

impl Goal for RaiderCelebrationGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        mob.get_mob_entity().living_entity.is_alive()
            && mob.get_mob_entity().get_target().is_none()
            && mob
                .as_raider()
                .is_some_and(|raider| raider.current_raid_matches(Raid::is_loss))
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn start(&mut self, mob: &dyn Mob) {
        if let Some(raider) = mob.as_raider() {
            raider.set_celebrating(true);
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(raider) = mob.as_raider() {
            raider.set_celebrating(false);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(raider) = mob.as_raider() else {
            return;
        };
        let mut random = mob.get_random();
        let mob_entity = mob.get_mob_entity();
        if !mob.get_entity().is_silent() && random.random_range(0..to_goal_ticks(100)) == 0 {
            mob_entity
                .living_entity
                .make_voice_sound(mob, raider.get_celebrate_sound());
        }
        if !mob.is_passenger() && random.random_range(0..to_goal_ticks(50)) == 0 {
            mob_entity
                .jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .jump();
        }
    }
}

mod move_through_village;
pub use move_through_village::RaiderMoveThroughVillageGoal;

pub use crate::entity::ai::goal::pathfind_to_raid::PathfindToRaidGoal;

/// Inherited goals in the insertion order of `PatrollingMonster` and `Raider`.
pub(super) fn register_goals(goals: &GoalSelector) {
    goals.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
    goals.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal::default()));
    goals.add_goal(3, Box::new(PathfindToRaidGoal::default()));
    goals.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
    goals.add_goal(5, Box::new(RaiderCelebrationGoal));
}

#[cfg(test)]
mod celebration_tests {
    use super::*;
    use crate::entity::{Entity, EntityBase, ai::test_support, mob::illusioner::IllusionerEntity};
    use crate::world::raid::RaidStatus;
    use pumpkin_util::{
        Difficulty,
        math::{position::BlockPos, vector3::Vector3},
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn illusioner_celebrates_a_lost_raid_until_it_acquires_a_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let mob = IllusionerEntity::new(Entity::new(world.clone(), pos, &EntityType::ILLUSIONER));
        let member: Arc<dyn EntityBase> = mob.clone();
        let mut raid = Raid::new(1, BlockPos::floored_v(pos), Difficulty::Normal);
        raid.join_raid(1, mob.get_entity().entity_uuid, &member);
        let mut goal = RaiderCelebrationGoal;
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .raid_map
            .insert(1, raid);
        assert!(!goal.can_start(mob.as_ref()));
        world
            .raids
            .lock()
            .map_err(|e| e.to_string())?
            .get_mut(1)
            .ok_or("missing raid")?
            .status = RaidStatus::Loss;
        assert!(goal.can_start(mob.as_ref()));
        goal.start(mob.as_ref());
        assert!(mob.is_celebrating());
        mob.mob_entity.set_target(Some(member));
        assert!(!goal.should_continue(mob.as_ref()));
        goal.stop(mob.as_ref());
        assert!(!mob.is_celebrating());
        mob.mob_entity.set_target(None);
        world.level.shutdown().await;
        Ok(())
    }
}
