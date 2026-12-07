use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::data_component_impl::{CustomNameImpl, EquipmentSlot};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::EntityBase;
use crate::entity::ai::behavior::fleeing::Flee;
use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::goal::{Controls, Goal};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::item::ItemEntity;
use crate::entity::mob::Mob;
use crate::entity::mob::patrol::{PatrolData, PatrollingMonster};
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

#[must_use]
pub fn create_ominous_banner() -> ItemStack {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::DataComponentImpl;
    let mut stack = ItemStack::new(1, &Item::WHITE_BANNER);
    stack.patch.push((
        DataComponent::CustomName,
        Some(
            CustomNameImpl {
                name: TextComponent::translate("block.minecraft.ominous_banner", []),
            }
            .to_dyn(),
        ),
    ));
    stack
}

#[must_use]
pub fn is_ominous_banner(stack: &ItemStack) -> bool {
    // The custom name is saved as plain text, so compare text rather than whole components.
    let name = |stack: &ItemStack| {
        stack
            .get_data_component::<CustomNameImpl>()
            .map(|custom| custom.name.clone().get_text())
    };
    let banner = create_ominous_banner();
    stack.item.id == banner.item.id && stack.item_count == 1 && name(stack) == name(&banner)
}

/// Vanilla `Raider.ALLOWED_ITEMS`.
fn is_dropped_ominous_banner(entity: &dyn EntityBase) -> bool {
    entity
        .cast_any()
        .downcast_ref::<ItemEntity>()
        .is_some_and(|item| {
            item.get_pickup_delay() == 0
                && is_ominous_banner(
                    &item
                        .get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                )
        })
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

    /// Vanilla `Raider.hasActiveRaid`. Locks the world's raids, do not call while holding them.
    fn has_active_raid(&self) -> bool {
        let Some(raid_id) = self.get_raider_data().raid_id.load() else {
            return false;
        };
        let world = self.get_mob_entity().living_entity.entity.world.load();
        let raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        raids.get(raid_id).is_some_and(Raid::is_active)
    }

    fn is_captain(&self) -> bool {
        self.is_patrol_leader()
    }

    fn get_celebrate_sound(&self) -> Sound;

    fn apply_raid_buffs(&self, _raid: &Raid, _wave: i32, _is_captain: bool) {}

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

/// One in this many ticks a raider holding ground calls out.
const AMBIENT_SOUND_CHANCE: i32 = 50;

/// Vanilla `HoldGroundAttackGoal.shoutTargeting`: the other raiders within 8 blocks.
fn raiders_in_shout_range(mob: &dyn Mob) -> Vec<Arc<dyn EntityBase>> {
    let entity = mob.get_entity();
    let bb = entity.bounding_box.load().expand(8.0, 8.0, 8.0);
    let mut nearby = entity.world.load().get_entities_at_box(&bb);
    nearby.retain(|cand| {
        cand.get_entity().entity_id != entity.entity_id
            && cand.get_mob().is_some_and(|m| m.as_raider().is_some())
    });
    nearby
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
        let mob_entity = mob.get_mob_entity();
        !raider.has_active_raid()
            && raider.is_patrolling()
            && mob_entity.get_target().is_some()
            && !mob_entity.is_attacking()
            && mob_entity
                .living_entity
                .get_last_hurt_by_mob()
                .is_none_or(|attacker| attacker.get_entity().entity_type != &EntityType::PLAYER)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob)
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();

        if let Some(target) = mob.get_mob_entity().get_target() {
            for ally in raiders_in_shout_range(mob) {
                if let Some(ally) = ally.get_mob() {
                    ally.get_mob_entity().set_target(Some(target.clone()));
                }
            }
        }
    }

    fn stop(&mut self, mob: &dyn Mob) {
        if let Some(target) = mob.get_mob_entity().get_target() {
            for ally in raiders_in_shout_range(mob) {
                if let Some(ally) = ally.get_mob() {
                    ally.get_mob_entity().set_target(Some(target.clone()));
                    ally.get_mob_entity().set_attacking(true);
                }
            }
            mob.get_mob_entity().set_attacking(true);
        }
    }

    fn should_run_every_tick(&self) -> bool {
        true
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(target) = mob.get_mob_entity().get_target() else {
            return;
        };
        let dist_sq = mob
            .get_entity()
            .pos
            .load()
            .squared_distance_to_vec(&target.get_entity().pos.load());

        if dist_sq > self.hostile_radius_sqr {
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_entity_with_range(&target, 30.0, 30.0);
            if rand::random_range(0..AMBIENT_SOUND_CHANCE) == 0 {
                mob.play_ambient_sound();
            }
        } else {
            mob.get_mob_entity().set_attacking(true);
        }
    }
}

/// Goal for raiders to pick up dropped ominous banners and become raid / patrol leaders.
pub struct ObtainRaidLeaderBannerGoal;

impl Goal for ObtainRaidLeaderBannerGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if !raider.can_be_leader() || raider.is_patrol_leader() {
            return false;
        }
        // Check if dropped banner nearby
        let entity = mob.get_entity();
        let world = entity.world.load();
        let bb = entity.bounding_box.load().expand(16.0, 4.0, 16.0);
        let nearby = world.get_entities_at_box(&bb);

        nearby.iter().any(|e| is_dropped_ominous_banner(e.as_ref()))
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(raider) = mob.as_raider() else {
            return;
        };
        if !raider.can_be_leader() || raider.is_patrol_leader() {
            return;
        }

        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let world = entity.world.load();
        let bb = entity.bounding_box.load().expand(16.0, 4.0, 16.0);
        let nearby = world.get_entities_at_box(&bb);

        for cand in nearby {
            if is_dropped_ominous_banner(cand.as_ref()) {
                let cand_pos = cand.get_entity().pos.load();
                let dist = pos.squared_distance_to_vec(&cand_pos);
                if dist < 2.0 {
                    raider.set_patrol_leader(true);
                    let banner = create_ominous_banner();
                    let living = &mob.get_mob_entity().living_entity;
                    if let Ok(mut equipment) = living.entity_equipment.try_lock() {
                        equipment.put(&EquipmentSlot::HEAD, banner.clone());
                        drop(equipment);
                        living.send_equipment_changes(&[(EquipmentSlot::HEAD, banner)]);
                    }
                    cand.get_entity().remove();
                    break;
                }
                let steered = mob.get_mob_entity().steered();
                let mut nav = steered.navigator();
                nav.set_progress(NavigatorGoal {
                    current_progress: pos,
                    destination: cand_pos,
                    speed: 1.15,
                });
                break;
            }
        }
    }
}

/// Goal for raiders celebrating victory.
pub struct RaiderCelebrationGoal;

impl Goal for RaiderCelebrationGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none() && raider.is_celebrating()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none() && raider.is_celebrating()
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
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let world = entity.world.load();

        let r: f32 = rand::random();
        if r < 0.02 && !entity.silent.load(Ordering::Relaxed) {
            world.play_sound(
                raider.get_celebrate_sound(),
                pumpkin_data::sound::SoundCategory::Hostile,
                &pos,
            );
        }
    }
}

/// Goal for moving through village homes during active raids.
pub struct RaiderMoveThroughVillageGoal {
    speed_modifier: f64,
}

impl RaiderMoveThroughVillageGoal {
    #[must_use]
    pub const fn new(speed_modifier: f64) -> Self {
        Self { speed_modifier }
    }
}

impl Goal for RaiderMoveThroughVillageGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if !raider.has_active_raid() {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none()
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let steered = mob.get_mob_entity().steered();
        let mut nav = steered.navigator();

        if nav.is_idle() {
            let dx: f64 = (rand::random::<f64>() - 0.5) * 32.0;
            let dz: f64 = (rand::random::<f64>() - 0.5) * 32.0;
            let dest = Vector3::new(pos.x + dx, pos.y, pos.z + dz);
            nav.set_progress(NavigatorGoal {
                current_progress: pos,
                destination: dest,
                speed: self.speed_modifier,
            });
        }
    }
}

pub use crate::entity::ai::goal::pathfind_to_raid::PathfindToRaidGoal;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::world;
    use crate::entity::r#type::from_type;
    use pumpkin_util::Difficulty;
    use pumpkin_util::math::position::BlockPos;
    use uuid::Uuid;

    #[tokio::test]
    async fn only_ominous_banners_attract_raiders() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let dropped = |stack, pickup_delay| {
            let item = ItemEntity::new(
                Entity::new(
                    world.clone(),
                    Vector3::new(0.5, 64.0, 0.5),
                    &EntityType::ITEM,
                ),
                stack,
            );
            item.set_pickup_delay(pickup_delay);
            is_dropped_ominous_banner(&item)
        };
        let reloaded = create_ominous_banner()
            .to_nbt()
            .and_then(|nbt| ItemStack::read_item_stack(&nbt))
            .ok_or("banner did not survive NBT")?;

        assert!(dropped(create_ominous_banner(), 0));
        assert!(dropped(reloaded, 0));
        assert!(!dropped(create_ominous_banner(), 1));
        assert!(!dropped(ItemStack::new(1, &Item::WHITE_BANNER), 0));
        assert!(!dropped(ItemStack::new(1, &Item::DIAMOND_SWORD), 0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn joining_a_wave_gives_an_active_raid() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let vindicator = from_type(
            &EntityType::VINDICATOR,
            Vector3::new(0.5, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let has_raid = || {
            vindicator
                .get_mob()
                .and_then(Mob::as_raider)
                .is_some_and(Raider::has_active_raid)
        };
        let raid = || Raid::new(1, BlockPos::new(0, 64, 0), Difficulty::Hard);
        let raids = || {
            world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };

        assert!(!has_raid());
        raids()
            .raid_map
            .entry(1)
            .or_insert_with(raid)
            .join_raid(1, Uuid::new_v4(), &vindicator);
        assert!(has_raid());
        if let Some(raid) = raids().get_mut(1) {
            raid.active = false;
        }
        assert!(!has_raid());
        raids().raid_map.remove(&1);
        assert!(!has_raid());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn patrol_holds_ground_until_the_target_is_close()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let spawn = |entity_type, x| {
            from_type(
                entity_type,
                Vector3::new(x, 64.0, 0.5),
                &world,
                Uuid::new_v4(),
            )
        };
        let vindicator = spawn(&EntityType::VINDICATOR, 0.5);
        let cow = spawn(&EntityType::COW, 14.5);
        let mob = vindicator.get_mob().ok_or("not a mob")?;
        mob.as_raider().ok_or("not a raider")?.set_patrolling(true);
        mob.get_mob_entity().set_target(Some(cow.clone()));
        let mut goal = HoldGroundAttackGoal::new(10.0);

        assert!(goal.can_start(mob));
        goal.tick(mob);
        assert!(goal.should_continue(mob));
        cow.get_entity().set_pos(Vector3::new(3.5, 64.0, 0.5));
        goal.tick(mob);
        assert!(mob.get_mob_entity().is_attacking());
        assert!(!goal.should_continue(mob));
        world.level.shutdown().await;
        Ok(())
    }
}
