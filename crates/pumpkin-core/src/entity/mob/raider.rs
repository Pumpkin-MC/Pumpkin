use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::banner_pattern::BannerPattern;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    BannerPatternHolder, BannerPatternLayer, BannerPatternsImpl, EquipmentSlot, ItemNameImpl,
    Rarity, RarityImpl, TooltipDisplayImpl,
};
use pumpkin_data::dye_color::DyeColor;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::EntityBase;
use crate::entity::ai::behavior::fleeing::Flee;
use crate::entity::ai::goal::revenge::RevengeGoal;
use crate::entity::ai::goal::{Controls, Goal, to_goal_ticks};
use crate::entity::ai::pathfinder::NavigatorGoal;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::item::ItemEntity;
use crate::entity::mob::Mob;
use crate::entity::mob::patrol::{PatrolData, PatrollingMonster};
use crate::world::raid::Raid;

#[must_use]
pub fn is_raider(entity_type: &'static EntityType) -> bool {
    entity_type.has_built_in_tag(&tag::EntityType::MINECRAFT_RAIDERS)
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
    let mut stack = ItemStack::new(1, &Item::WHITE_BANNER);
    stack.set_data_component(BannerPatternsImpl {
        layers: vec![
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::Rhombus),
                color: DyeColor::Cyan,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::StripeBottom),
                color: DyeColor::LightGray,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::StripeCenter),
                color: DyeColor::Gray,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::Border),
                color: DyeColor::LightGray,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::StripeMiddle),
                color: DyeColor::Black,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::HalfHorizontal),
                color: DyeColor::LightGray,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::Circle),
                color: DyeColor::LightGray,
            },
            BannerPatternLayer {
                pattern: BannerPatternHolder::Reference(BannerPattern::Border),
                color: DyeColor::Black,
            },
        ],
    });
    stack.set_data_component(TooltipDisplayImpl {
        split_lines: true,
        hide_tooltip: false,
        hidden_components: Cow::Borrowed(&[DataComponent::BannerPatterns]),
    });
    stack.set_data_component(ItemNameImpl {
        name: Cow::Borrowed("block.minecraft.ominous_banner"),
    });
    stack.set_data_component(RarityImpl {
        rarity: Rarity::Uncommon,
    });
    stack
}

#[must_use]
pub fn is_ominous_banner(stack: &ItemStack) -> bool {
    stack.are_equal(&create_ominous_banner())
}

/// Vanilla `Raider.ALLOWED_ITEMS`.
fn is_dropped_ominous_banner(entity: &dyn EntityBase) -> bool {
    entity
        .cast_any()
        .downcast_ref::<ItemEntity>()
        .is_some_and(|item| {
            !item.get_entity().is_removed()
                && item.get_pickup_delay() == 0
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
        data.raid_id.store(nbt.get_int("RaidId"));
    }

    /// Registers a loaded raider's saved `RaidId` after the entity is published to
    /// `world.entities`. Callers must hold `world.raids_tick_lock`.
    fn register_restored_raid_membership(&self) {
        let data = self.get_raider_data();
        let Some(raid_id) = data.raid_id.load() else {
            return;
        };
        let world = self.get_mob_entity().living_entity.entity.world.load();
        let mut raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(raid) = raids.get_mut(raid_id)
            && !raid.is_stopped()
        {
            let wave = data.wave.load(Ordering::Relaxed);
            let uuid = self.get_mob_entity().living_entity.entity.entity_uuid;
            raid.group_raider_map.entry(wave).or_default().insert(uuid);
            if self.is_patrol_leader() {
                raid.group_to_leader_map.insert(wave, uuid);
            }
        } else {
            data.raid_id.store(None);
        }
    }
}

/// Vanilla `Raider.aiStep` server-side bookkeeping.
pub fn tick_raider(raider: &dyn Raider) {
    let mob_entity = raider.get_mob_entity();
    let living = &mob_entity.living_entity;
    if !living.is_alive() {
        return;
    }
    let entity = &living.entity;
    let has_active_raid = raider.has_active_raid();
    if has_active_raid
        && let Some(target) = mob_entity.get_target()
        && (target.get_entity().entity_type == &EntityType::PLAYER
            || target.get_entity().entity_type == &EntityType::IRON_GOLEM)
    {
        living.no_action_time.store(0, Ordering::Relaxed);
    }

    if !has_active_raid
        && raider.can_join_raid()
        && living.no_action_time.load(Ordering::Relaxed) <= 2400
        && entity.tick_count.load(Ordering::Relaxed) % 20 == 0
    {
        let world = entity.world.load();
        let pos = entity.block_pos.load();
        let mut raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(raid) = raids.get_raid_at_mut(&pos)
            && raid.is_active()
            && !raid.is_over()
            && raid.get_groups_spawned() > 0
        {
            let wave = raid.get_groups_spawned();
            raid.join_existing_raider(wave, entity.entity_uuid, raider);
            let update = raid.prepare_bossbar_update(&world);
            drop(raids);
            if let Some(update) = update {
                update.apply(&world);
            }
        }
    }
}

/// Vanilla `Raider.hurtServer` and `Raider.die` raid bookkeeping.
pub fn on_raider_damaged(raider: &dyn Raider, cause: Option<&dyn crate::entity::EntityBase>) {
    let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
        return;
    };
    let living = &raider.get_mob_entity().living_entity;
    let entity = &living.entity;
    let world = entity.world.load();
    let mut raids = world
        .raids
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(raid) = raids.get_mut(raid_id) else {
        return;
    };
    let changed = if living.dead.load(Ordering::Relaxed) {
        if raider.is_patrol_leader() {
            raid.remove_leader(raider.get_wave());
        }
        if let Some(player) = cause.and_then(|c| c.get_player()) {
            raid.add_hero_of_the_village(player.gameprofile.id);
        }
        raid.detach_raider(entity.entity_uuid, raider, false)
    } else {
        raid.is_active()
    };
    if changed {
        let update = raid.prepare_bossbar_update(&world);
        drop(raids);
        if let Some(update) = update {
            update.apply(&world);
        }
    }
}

/// Vanilla `Raider.pickUpItem` wave-leader ominous banner transfer.
/// Returns `true` when the item was handled as a raid banner pickup.
pub fn try_pick_up_raid_banner(raider: &dyn Raider, item: &ItemEntity) -> bool {
    if !raider.can_be_leader() {
        return false;
    }
    let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
        return false;
    };
    let stack = item
        .get_item_stack()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if !is_ominous_banner(&stack) {
        return false;
    }

    let mob_entity = raider.get_mob_entity();
    let living = &mob_entity.living_entity;
    let world = living.entity.world.load();
    let wave = raider.get_wave();
    let can_claim = {
        let raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        raids
            .get(raid_id)
            .is_some_and(|raid| raid.is_active() && raid.get_leader(wave).is_none())
    };
    if !can_claim {
        return false;
    }

    let Some(taken) = living.pick_up_from(item, stack.item_count, |ground| {
        std::mem::replace(ground, ItemStack::EMPTY.clone())
    }) else {
        return true;
    };

    let current = living
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::HEAD);
    let drop_chance = mob_entity.drop_chance(&EquipmentSlot::HEAD);
    if !current.is_empty() && (rand::random::<f32>() - 0.1).max(0.0) < drop_chance {
        living.entity.spawn_at_location(current);
    }

    mob_entity.set_item_slot_and_drop_when_killed(&EquipmentSlot::HEAD, taken);

    let claimed = {
        let mut raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(raid) = raids.get_mut(raid_id)
            && raid.is_active()
            && raid.get_leader(wave).is_none()
        {
            raid.set_leader(wave, living.entity.entity_uuid);
            true
        } else {
            false
        }
    };
    if claimed {
        raider.set_patrol_leader(true);
    }
    true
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

/// Vanilla `ObtainRaidLeaderBannerGoal.cannotPickUpBanner`.
fn cannot_pick_up_banner(mob: &dyn Mob, raider: &dyn Raider) -> bool {
    if !raider.can_be_leader() {
        return true;
    }
    let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
        return true;
    };
    let head_item = mob
        .get_mob_entity()
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&EquipmentSlot::HEAD);
    if is_ominous_banner(&head_item) {
        return true;
    }
    let world = mob.get_entity().world.load();
    let leader_uuid = {
        let raids = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(raid) = raids.get(raid_id) else {
            return true;
        };
        if !raid.is_active() || raid.is_over() {
            return true;
        }
        raid.get_leader(raider.get_wave())
    };
    leader_uuid.is_some_and(|uuid| {
        world
            .get_entity_by_uuid(uuid)
            .and_then(|e| {
                e.get_living_entity()
                    .map(super::super::living::LivingEntity::is_alive)
            })
            .unwrap_or(false)
    })
}

/// Goal for raiders to pick up dropped ominous banners and become raid / patrol leaders.
pub struct ObtainRaidLeaderBannerGoal;

impl Goal for ObtainRaidLeaderBannerGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if cannot_pick_up_banner(mob, raider) {
            return false;
        }
        let entity = mob.get_entity();
        let world = entity.world.load();
        let follow_range = mob
            .get_mob_entity()
            .living_entity
            .get_attribute_value(&Attributes::FOLLOW_RANGE);
        let bb = entity
            .bounding_box
            .load()
            .expand(follow_range, 8.0, follow_range);
        let nearby = world.get_entities_at_box(&bb);

        nearby.iter().any(|e| is_dropped_ominous_banner(e.as_ref()))
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob)
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(raider) = mob.as_raider() else {
            return;
        };
        if cannot_pick_up_banner(mob, raider) {
            return;
        }

        let entity = mob.get_entity();
        let pos = entity.pos.load();
        let world = entity.world.load();
        let follow_range = mob
            .get_mob_entity()
            .living_entity
            .get_attribute_value(&Attributes::FOLLOW_RANGE);
        let bb = entity
            .bounding_box
            .load()
            .expand(follow_range, 8.0, follow_range);
        let nearby = world.get_entities_at_box(&bb);

        for cand in nearby {
            if is_dropped_ominous_banner(cand.as_ref()) {
                let cand_pos = cand.get_entity().pos.load();
                let dist = pos.squared_distance_to_vec(&cand_pos);
                if dist < 1.414 * 1.414
                    && let Some(item) = cand.get_item_entity()
                {
                    mob.pick_up_item(item);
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
    fn controls(&self) -> Controls {
        Controls::MOVE
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(raider) = mob.as_raider() else {
            return false;
        };
        if !mob.get_mob_entity().living_entity.is_alive()
            || mob.get_mob_entity().get_target().is_some()
        {
            return false;
        }
        let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
            return false;
        };
        let world = mob.get_entity().world.load();
        world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(raid_id)
            .is_some_and(Raid::is_loss)
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob)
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
        if !entity.has_vehicle() && mob.get_random().random_range(0..to_goal_ticks(50)) == 0 {
            mob.get_mob_entity()
                .jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .jump();
        }
        if mob.get_random().random_range(0..to_goal_ticks(100)) == 0
            && !entity.silent.load(Ordering::Relaxed)
        {
            mob.play_entity_sound(raider.get_celebrate_sound(), 1.0, 1.0);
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
        let Some(raid_id) = raider.get_raider_data().raid_id.load() else {
            return false;
        };
        let world = mob.get_entity().world.load();
        let is_ongoing_raid = world
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(raid_id)
            .is_some_and(|raid| raid.is_active() && !raid.is_over());
        if !is_ongoing_raid {
            return false;
        }
        let target = mob.get_mob_entity().get_target().clone();
        target.is_none()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.can_start(mob)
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
