use super::{
    Entity, EntityBase, GearDamage, LeashTick, ai::pathfinder::Navigator, living::LivingEntity,
};
use crate::block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION;
use crate::entity::ai::behavior::temperament::Temperament;
use crate::entity::ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag};
use crate::entity::ai::brain::memory::value::MemoryValue;
use crate::entity::ai::brain::memory::{MemoryModuleId, MemoryModuleType, PackedMemories, types};
use crate::entity::ai::brain::{Brain, BrainEffect, BrainState, run_brain_effects};
use crate::entity::ai::control::body_rotation_control::BodyRotationControl;
use crate::entity::ai::control::jump_control::JumpControl;
use crate::entity::ai::control::look_control::LookControl;
use crate::entity::ai::control::move_control::MoveControl;
use crate::entity::ai::control::{LookControlTrait, MoveControlTrait};
use crate::entity::ai::goal::{
    Controls, GoalReach, escape_danger::EscapeDangerGoal, goal_selector::GoalSelector,
};
use crate::entity::ai::sensing::Sensing;
use crate::entity::living::prevents_armor_change;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::player::Player;
use crate::entity::predicate::EntityPredicate;
use crate::entity::projectile::arrow::ArrowEntity;
use crate::entity::projectile_deflection::{ProjectileDeflection, default_deflection};
use crate::entity::vehicle::boat::BoatEntity;
use crate::plugin::api::events::entity::entity_target::{EntityTargetEvent, TargetReason};
use crate::plugin::api::events::player::player_shear_entity::PlayerShearEntityEvent;
use crate::server::Server;
use crate::world::World;
use crate::world::brightness::DAYLIGHT_BRIGHTNESS;
use crate::world::entity_islands::{self, AuditedReach};
use crate::world::game_event::notified_area;
use crate::world::natural_spawner::is_valid_spawn_floor;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::data_component_impl::{AttackRangeImpl, EquipmentSlot, EquippableImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_data::{Block, BlockId, BlockState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::wrap_degrees;
use pumpkin_util::random::RandomGenerator;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::version::JavaMinecraftVersion;
use rand::RngExt;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use uuid::Uuid;

pub mod abstract_piglin;
pub mod bat;
pub mod blaze;
pub mod breeze;
pub mod cave_spider;
pub mod conversion;
pub mod creaking;
pub mod creeper;
pub mod crossbow_attack_mob;
pub mod cube_mob;
pub mod elder_guardian;
pub mod enderman;
pub mod endermite;
pub mod equipment;
pub mod evoker;
pub mod ghast;
pub mod giant;
pub mod guardian;
pub mod hoglin;
pub mod hoglin_ai;
pub mod hoglin_base;
pub mod illusioner;
pub mod magma_cube;
pub mod metadata;
pub mod neutral;
pub mod patrol;
pub mod phantom;
pub mod piglin;
pub mod piglin_ai;
pub mod piglin_brute;
pub mod pillager;
pub mod raider;
pub mod ravager;
pub mod shulker;
pub mod silverfish;
pub mod skeleton;
pub mod slime;
pub mod spawn;
pub mod spider;
pub mod sulfur_cube;
pub mod sun_burn;
pub mod vex;
pub mod vindicator;
pub mod warden;
pub mod warden_spawn_tracker;
pub mod witch;
pub mod zoglin;
pub mod zombie;
pub mod zombified_piglin;

pub use metadata::MobMetadata;

/// Vanilla `Monster.getWalkTargetValue`: darker spots score higher.
pub fn monster_walk_target_value(level: &dyn SpawnRuleLevel, pos: &BlockPos) -> f32 {
    -level.get_pathfinding_cost_from_light_levels(pos)
}

/// Vanilla `AbstractSkeleton.rideTick` and `Drowned.rideTick`: face the way the steered mob faces.
pub fn copy_steered_vehicle_body_yaw<M: Mob + ?Sized>(mob: &M) {
    if let Some(vehicle) = mob.get_mob_entity().steered().vehicle() {
        let body_yaw = vehicle.get_entity().body_yaw.load();
        mob.get_entity().body_yaw.store(body_yaw);
    }
}

/// The mob whose navigation and movement control a mob drives: its own, or the mob it steers.
pub struct SteeredMob<'a> {
    rider: &'a MobEntity,
    vehicle: Option<Arc<dyn EntityBase>>,
}

impl SteeredMob<'_> {
    /// Vanilla `getControlledVehicle` when it is a mob this one steers.
    #[must_use]
    pub fn vehicle(&self) -> Option<&dyn EntityBase> {
        self.vehicle.as_deref()
    }

    #[must_use]
    pub fn mob_entity(&self) -> &MobEntity {
        self.vehicle
            .as_deref()
            .and_then(EntityBase::get_mob)
            .map_or(self.rider, |mob| mob.get_mob_entity())
    }

    pub fn navigator(&self) -> std::sync::MutexGuard<'_, Navigator> {
        self.mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn move_control(&self) -> std::sync::MutexGuard<'_, Box<dyn MoveControlTrait>> {
        self.mob_entity()
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub struct MobEntity {
    pub living_entity: LivingEntity,
    pub goals_selector: GoalSelector,
    pub target_selector: GoalSelector,
    /// Move and look controls lock this while held, so never lock a control while holding it.
    pub navigator: std::sync::Mutex<Navigator>,
    pending_navigation_updates: crossbeam::queue::SegQueue<(Option<BlockPos>, Uuid, u64)>,
    pub target: std::sync::Mutex<Option<Weak<dyn EntityBase>>>,
    // Opt-in species initialize their brain before exposing the mob.
    pub(in crate::entity) brain_attack_target_filter: Option<fn(&EntityType) -> bool>,
    pub look_control: std::sync::Mutex<Box<dyn LookControlTrait>>,
    pub sensing: std::sync::Mutex<Sensing>,
    pub move_control: std::sync::Mutex<Box<dyn MoveControlTrait>>,
    pub jump_control: std::sync::Mutex<JumpControl>,
    pub body_rotation_control: std::sync::Mutex<BodyRotationControl>,
    brain: std::sync::Mutex<Option<Brain>>,
    brain_memory_clear_requested: AtomicBool,
    brain_refresh_requested: AtomicBool,
    removal_cleanup_done: AtomicBool,
    pub position_target: AtomicCell<BlockPos>,
    pub position_target_range: AtomicI32,
    /// Set while a leash holds the home, so dropping the leash clears it.
    was_leashed: AtomicBool,
    pub love_ticks: AtomicI32,
    pub breeding_cooldown: AtomicI32,
    pub breeder: AtomicCell<Option<Uuid>>,
    pub persistence_required: AtomicBool,
    pub death_loot_table: std::sync::Mutex<Option<String>>,
    pub death_loot_table_seed: AtomicI64,
    pub ambient_sound_time: AtomicI32,
    pending_riders: std::sync::Mutex<Vec<Arc<dyn EntityBase>>>,
    pending_vehicle: std::sync::Mutex<Option<Arc<dyn EntityBase>>>,
    mob_flags: AtomicU8,
}
/// Vanilla `Mob.DEFAULT_ATTACK_REACH`: `Math.sqrt(2.04F) - 0.6F`, from floats
const DEFAULT_ATTACK_REACH: f64 = 0.828_285_648_512_600_4;

const FOLLOW_LEASH_WANTED_DISTANCE: f32 = 2.0;

/// Slots whose equipment adds experience: every slot but the saddle.
const EXPERIENCE_EQUIPMENT_SLOTS: [EquipmentSlot; 7] = [
    EquipmentSlot::MAIN_HAND,
    EquipmentSlot::OFF_HAND,
    EquipmentSlot::FEET,
    EquipmentSlot::LEGS,
    EquipmentSlot::CHEST,
    EquipmentSlot::HEAD,
    EquipmentSlot::BODY,
];

pub(crate) fn resolve_target_change<M: Mob + ?Sized>(
    caller: &M,
    previous_id: Option<i32>,
    target: Option<Arc<dyn EntityBase>>,
    reason: TargetReason,
) -> Result<Option<Arc<dyn EntityBase>>, ()> {
    let mob = caller.get_mob_entity();
    let mut target = caller.as_valid_target(target);
    let target_id = target.as_ref().map(|t| t.get_entity().entity_id);
    // Unchanged: refresh the handle, no event.
    if previous_id == target_id {
        return Ok(target);
    }
    let world = mob.living_entity.entity.world.load_full();
    if let Some(server) = world.server.upgrade() {
        let event = EntityTargetEvent::new(mob.living_entity.entity.entity_id, target_id, reason);
        let event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return Err(());
        }
        if event.target_id != target_id {
            target = event
                .target_id
                .and_then(|id| world.get_entity_by_id(id))
                .filter(|entity| entity.get_living_entity().is_some());
        }
        // A listener can invalidate the proposed target without changing its ID.
        if mob.brain_attack_target_filter.is_some()
            && event.target_id.is_some()
            && target
                .as_ref()
                .is_none_or(|t| !mob.accepts_target(t.as_ref()))
        {
            return Err(());
        }
    }
    Ok(target)
}

#[derive(PartialEq, Eq)]
enum BrainCallbackResult {
    Complete,
    Interrupted,
    Superseded,
}

impl MobEntity {
    /// Vanilla `Mob.getNavigation`/`getMoveControl`: a rider steering a mob drives that mob.
    /// Only the mob's own AI step ticks its own navigator and move control directly.
    pub fn steered(&self) -> SteeredMob<'_> {
        let entity = &self.living_entity.entity;
        let vehicle = entity.get_vehicle().filter(|vehicle| {
            vehicle.get_mob().is_some()
                && vehicle
                    .get_controlling_passenger()
                    .is_some_and(|rider| rider.get_entity().entity_id == entity.entity_id)
        });
        SteeredMob {
            rider: self,
            vehicle,
        }
    }

    /// Vanilla `Mob.onAttributeUpdated`: follow and tempt range changes resize the path search.
    pub(crate) fn on_attribute_updated(&self, attribute: u8) {
        if attribute == Attributes::FOLLOW_RANGE.id || attribute == Attributes::TEMPT_RANGE.id {
            self.steered()
                .navigator()
                .update_pathfinder_max_visited_nodes();
        }
    }

    pub fn set_speed(&self, speed: f32) {
        self.living_entity.set_speed(speed);
        let input = self.living_entity.movement_input.load();
        self.living_entity
            .movement_input
            .store(Vector3::new(input.x, input.y, f64::from(speed)));
    }

    /// Vanilla `Mob.stopInPlace`.
    pub fn stop_in_place(&self) {
        self.steered().navigator().stop();
        // Sideways and upward input; `set_speed` clears the forward input.
        self.living_entity.movement_input.store(Vector3::default());
        self.set_speed(0.0);
        self.living_entity.entity.velocity.store(Vector3::default());
        self.living_entity.entity.reset_angular_leash_momentum();
    }

    const CONTROL_FLAGS_UPDATE_INTERVAL: i32 = 5;
    const AI_DISABLED_FLAG: u8 = 1;
    const LEFT_HANDED_FLAG: u8 = 2;
    const ATTACKING_FLAG: u8 = 4;
    const CAN_PICK_UP_LOOT_FLAG: u8 = 8;

    pub const MAX_WEARING_ARMOR_CHANCE: f32 = 0.15;
    pub const DEFAULT_AMBIENT_SOUND_INTERVAL: i32 = 80;
    pub const WEARING_ARMOR_UPGRADE_MATERIAL_CHANCE: f32 = 0.1087;
    pub const WEARING_ARMOR_UPGRADE_MATERIAL_ATTEMPTS: f32 = 3.0;
    pub const MAX_PICKUP_LOOT_CHANCE: f32 = 0.55;
    pub const ITEM_PICKUP_REACH: Vector3<f64> = Vector3::new(1.0, 0.0, 1.0);
    pub const MAX_ENCHANTED_ARMOR_CHANCE: f32 = 0.5;
    pub const MAX_ENCHANTED_WEAPON_CHANCE: f32 = 0.25;
    pub const GUARANTEED_DROP_CHANCE: f32 = 2.0;
    pub const EQUIPMENT_POPULATION_ORDER: [EquipmentSlot; 4] = [
        EquipmentSlot::HEAD,
        EquipmentSlot::CHEST,
        EquipmentSlot::LEGS,
        EquipmentSlot::FEET,
    ];

    #[must_use]
    pub const fn get_equipment_for_slot(
        slot: &EquipmentSlot,
        armor_type: i32,
    ) -> Option<&'static Item> {
        match slot {
            EquipmentSlot::Head(_) => match armor_type {
                0 => Some(&Item::LEATHER_HELMET),
                1 => Some(&Item::COPPER_HELMET),
                2 => Some(&Item::GOLDEN_HELMET),
                3 => Some(&Item::CHAINMAIL_HELMET),
                4 => Some(&Item::IRON_HELMET),
                5 => Some(&Item::DIAMOND_HELMET),
                _ => None,
            },
            EquipmentSlot::Chest(_) => match armor_type {
                0 => Some(&Item::LEATHER_CHESTPLATE),
                1 => Some(&Item::COPPER_CHESTPLATE),
                2 => Some(&Item::GOLDEN_CHESTPLATE),
                3 => Some(&Item::CHAINMAIL_CHESTPLATE),
                4 => Some(&Item::IRON_CHESTPLATE),
                5 => Some(&Item::DIAMOND_CHESTPLATE),
                _ => None,
            },
            EquipmentSlot::Legs(_) => match armor_type {
                0 => Some(&Item::LEATHER_LEGGINGS),
                1 => Some(&Item::COPPER_LEGGINGS),
                2 => Some(&Item::GOLDEN_LEGGINGS),
                3 => Some(&Item::CHAINMAIL_LEGGINGS),
                4 => Some(&Item::IRON_LEGGINGS),
                5 => Some(&Item::DIAMOND_LEGGINGS),
                _ => None,
            },
            EquipmentSlot::Feet(_) => match armor_type {
                0 => Some(&Item::LEATHER_BOOTS),
                1 => Some(&Item::COPPER_BOOTS),
                2 => Some(&Item::GOLDEN_BOOTS),
                3 => Some(&Item::CHAINMAIL_BOOTS),
                4 => Some(&Item::IRON_BOOTS),
                5 => Some(&Item::DIAMOND_BOOTS),
                _ => None,
            },
            _ => None,
        }
    }

    #[must_use]
    pub fn new(entity: Entity) -> Self {
        Self {
            living_entity: LivingEntity::new(entity),
            goals_selector: GoalSelector::default(),
            target_selector: GoalSelector::default(),
            navigator: std::sync::Mutex::new(Navigator::default()),
            pending_navigation_updates: crossbeam::queue::SegQueue::new(),
            target: std::sync::Mutex::new(None),
            brain_attack_target_filter: None,
            look_control: std::sync::Mutex::new(Box::new(LookControl::default())),
            sensing: std::sync::Mutex::new(Sensing::default()),
            move_control: std::sync::Mutex::new(Box::new(MoveControl::default())),
            jump_control: std::sync::Mutex::new(JumpControl::default()),
            body_rotation_control: std::sync::Mutex::new(BodyRotationControl::default()),
            brain: std::sync::Mutex::new(None),
            brain_memory_clear_requested: AtomicBool::new(false),
            brain_refresh_requested: AtomicBool::new(false),
            removal_cleanup_done: AtomicBool::new(false),
            position_target: AtomicCell::new(BlockPos::ZERO),
            position_target_range: AtomicI32::new(-1),
            was_leashed: AtomicBool::new(false),
            love_ticks: AtomicI32::new(0),
            breeding_cooldown: AtomicI32::new(0),
            breeder: AtomicCell::new(None),
            persistence_required: AtomicBool::new(false),
            death_loot_table: std::sync::Mutex::new(None),
            death_loot_table_seed: AtomicI64::new(0),
            ambient_sound_time: AtomicI32::new(0),
            pending_riders: std::sync::Mutex::new(Vec::new()),
            pending_vehicle: std::sync::Mutex::new(None),
            mob_flags: AtomicU8::new(0),
        }
    }

    pub fn set_home_to(&self, center: BlockPos, radius: i32) {
        self.position_target.store(center);
        self.position_target_range.store(radius, Relaxed);
    }

    pub fn clear_home(&self) {
        self.position_target_range.store(-1, Relaxed);
    }

    /// Runs the mob side of [`Entity::tick_leash`].
    fn tick_leash(&self, mob: &dyn Mob) {
        let entity = &self.living_entity.entity;
        match entity.tick_leash(mob) {
            LeashTick::NotLeashed => {}
            LeashTick::Snapped => self.goals_selector.disable_control(Controls::MOVE),
            LeashTick::Elastic(holder) => {
                self.when_leashed_to(mob, &*holder);
                entity.check_fall_distance_accumulation();
                mob.on_elastic_leash_pull();
            }
            LeashTick::CloseRange(holder) => {
                self.when_leashed_to(mob, &*holder);
                self.close_range_leash_behaviour(mob, &*holder);
            }
        }
        if !entity.is_leashed() && self.was_leashed.swap(false, Relaxed) {
            self.clear_home();
        }
    }

    fn when_leashed_to(&self, mob: &dyn Mob, holder: &dyn EntityBase) {
        self.was_leashed.store(true, Relaxed);
        self.set_home_to(
            holder.get_entity().block_pos.load(),
            mob.mob_leash_elastic_distance() as i32 - 1,
        );
    }

    fn close_range_leash_behaviour(&self, mob: &dyn Mob, holder: &dyn EntityBase) {
        if !mob.should_stay_close_to_leash_holder() || mob.is_panicking() {
            return;
        }
        self.goals_selector.enable_control(Controls::MOVE);
        let pos = self.living_entity.entity.pos.load();
        let holder_pos = holder.get_entity().pos.load();
        let distance = pos.squared_distance_to_vec(&holder_pos).sqrt() as f32;
        let delta = (holder_pos - pos).normalize()
            * f64::from((distance - FOLLOW_LEASH_WANTED_DISTANCE).max(0.0));
        let target = pos + delta;
        self.steered().navigator().move_to_coords(
            target.x,
            target.y,
            target.z,
            mob.follow_leash_speed(),
            &self.living_entity,
        );
    }

    pub fn has_position_target(&self) -> bool {
        self.position_target_range.load(Relaxed) != -1
    }

    pub fn is_in_position_target_range(&self) -> bool {
        self.is_in_position_target_range_pos(&self.living_entity.entity.block_pos.load())
    }

    pub fn is_in_position_target_range_pos(&self, block_pos: &BlockPos) -> bool {
        let position_target_range = self.position_target_range.load(Relaxed);
        if position_target_range == -1 {
            true
        } else {
            let target = self.position_target.load();
            let dx = i64::from(target.0.x) - i64::from(block_pos.0.x);
            let dy = i64::from(target.0.y) - i64::from(block_pos.0.y);
            let dz = i64::from(target.0.z) - i64::from(block_pos.0.z);
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let range = i64::from(position_target_range);
            dist_sq < range * range
        }
    }

    pub fn set_attacking(&self, attacking: bool) {
        self.set_mob_flag(Self::ATTACKING_FLAG, attacking);
    }

    pub fn is_attacking(&self) -> bool {
        (self.mob_flags.load(Relaxed) & Self::ATTACKING_FLAG) != 0
    }

    pub fn set_left_handed(&self, left_handed: bool) {
        self.set_mob_flag(Self::LEFT_HANDED_FLAG, left_handed);
    }

    pub fn can_pick_up_loot(&self) -> bool {
        (self.mob_flags.load(Relaxed) & Self::CAN_PICK_UP_LOOT_FLAG) != 0
    }

    pub fn set_can_pick_up_loot(&self, value: bool) {
        self.set_mob_flag(Self::CAN_PICK_UP_LOOT_FLAG, value);
    }

    pub fn is_left_handed(&self) -> bool {
        (self.mob_flags.load(Relaxed) & Self::LEFT_HANDED_FLAG) != 0
    }

    pub fn set_no_ai(&self, no_ai: bool) {
        self.set_mob_flag(Self::AI_DISABLED_FLAG, no_ai);
    }

    pub fn is_no_ai(&self) -> bool {
        (self.mob_flags.load(Relaxed) & Self::AI_DISABLED_FLAG) != 0
    }

    pub(crate) fn on_navigation_block_changed(
        &self,
        position: BlockPos,
        world: Uuid,
        sequence: u64,
    ) {
        self.pending_navigation_updates
            .push((Some(position), world, sequence));
        self.process_navigation_updates();
    }

    pub(crate) fn on_navigation_overflow(&self, world: Uuid, sequence: u64) {
        self.pending_navigation_updates
            .push((None, world, sequence));
        self.process_navigation_updates();
    }

    pub(crate) fn process_navigation_updates(&self) {
        if self.pending_navigation_updates.is_empty() {
            return;
        }
        let mut navigator = match self.navigator.try_lock() {
            Ok(navigator) => navigator,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        self.apply_navigation_updates(&mut navigator);
    }

    fn apply_navigation_updates(&self, navigator: &mut Navigator) {
        // A search can enqueue more changes; leave those for the next owner boundary.
        for _ in 0..self.pending_navigation_updates.len() {
            let Some((position, world, sequence)) = self.pending_navigation_updates.pop() else {
                break;
            };
            if self.living_entity.entity.world.load().uuid == world
                && navigator.get_path().is_some_and(|path| {
                    path.world_change
                        .is_none_or(|(path_world, seen)| path_world == world && seen < sequence)
                })
                && position
                    .is_none_or(|pos| navigator.should_recompute_path(&self.living_entity, pos))
            {
                navigator.recompute_path(&self.living_entity);
            }
        }
    }

    /// Vanilla `Mob.serverAiStep`: sensing, goals, navigation and controls.
    pub fn server_ai_step(&self, mob: &dyn Mob, caller: &dyn EntityBase) {
        self.living_entity.no_action_time.fetch_add(1, Relaxed);
        let tick_count = self.living_entity.entity.tick_count.load(Relaxed);
        let entity_id = self.living_entity.entity.entity_id;

        self.process_navigation_updates();

        self.sensing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tick();

        if (tick_count + entity_id) % 2 != 0 && tick_count > 1 {
            GoalSelector::tick_goals(&self.target_selector, mob, false);
            GoalSelector::tick_goals(&self.goals_selector, mob, false);
        } else {
            GoalSelector::tick(&self.target_selector, mob);
            GoalSelector::tick(&self.goals_selector, mob);
        }

        let navigation_target = {
            let mut navigator = self
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.apply_navigation_updates(&mut navigator);
            if mob.ticks_navigation() {
                navigator.tick(&self.living_entity)
            } else {
                None
            }
        };

        // Vanilla PathNavigation.tick hands its waypoint to `mob.getMoveControl()`.
        if let Some(target) = navigation_target {
            self.steered().move_control().set_wanted_position(
                target.position.x,
                target.position.y,
                target.position.z,
                target.speed_modifier,
            );
        }

        // Vanilla `Animal.customServerAiStep`: love mode only lasts while adult and off cooldown.
        if mob.as_animal().is_some() && mob.as_ageable().is_some_and(|a| a.get_age() != 0) {
            self.reset_love_ticks();
        }
        mob.custom_server_ai_step(caller);

        if mob.ticks_move_control() {
            let mut move_control = self
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            move_control.tick(mob);
        }

        if mob.ticks_look_control() {
            let mut look_control = self
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            look_control.tick(mob);
        }

        if mob.ticks_jump_control() {
            self.jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .tick(mob);
        } else {
            mob.tick_jump_control(false);
        }
    }

    pub fn clear_ai_goals(&self, mob: &dyn Mob) {
        self.goals_selector.clear(mob);
        self.target_selector.clear(mob);
    }

    #[must_use]
    pub fn drop_chance(&self, slot: &EquipmentSlot) -> f32 {
        self.living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
            .copied()
            .unwrap_or(crate::entity::mob::equipment::DEFAULT_EQUIPMENT_DROP_CHANCE)
    }

    pub fn set_persistence_required(&self) {
        self.persistence_required.store(true, Relaxed);
    }

    pub fn look_at(&self, target: &Entity, max_yaw: f32, max_pitch: f32) {
        let entity = &self.living_entity.entity;
        let pos = entity.pos.load();
        let target_pos = target.pos.load();
        let dx = target_pos.x - pos.x;
        let dz = target_pos.z - pos.z;
        let dy = target.get_eye_y() - entity.get_eye_y();
        let yaw = (dz.atan2(dx).to_degrees() as f32) - 90.0;
        let pitch = -(dy.atan2(dx.hypot(dz)).to_degrees() as f32);
        let rotlerp = |from: f32, to: f32, max: f32| {
            from + pumpkin_util::math::wrap_degrees(to - from).clamp(-max, max)
        };
        entity
            .pitch
            .store(rotlerp(entity.pitch.load(), pitch, max_pitch));
        entity.yaw.store(rotlerp(entity.yaw.load(), yaw, max_yaw));
    }

    pub fn set_drop_chance(&self, slot: &EquipmentSlot, chance: f32) {
        self.living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(slot.clone(), chance);
    }

    pub fn set_guaranteed_drop(&self, slot: &EquipmentSlot) {
        self.set_drop_chance(slot, Self::GUARANTEED_DROP_CHANCE);
    }

    pub fn drop_preserved_equipment(&self) {
        let preserved_slots: Vec<EquipmentSlot> = self
            .living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, chance)| **chance > 1.0)
            .map(|(slot, _)| slot.clone())
            .collect();

        for slot in preserved_slots {
            let item = self.set_item_slot(&slot, ItemStack::EMPTY.clone());
            self.living_entity.entity.spawn_at_location(item);
        }
    }

    /// Equips `stack` and tells tracking clients, returning what was in the slot.
    pub fn set_item_slot(&self, slot: &EquipmentSlot, stack: ItemStack) -> ItemStack {
        let previous = self
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(slot, stack.clone());
        self.living_entity
            .send_equipment_changes(&[(slot.clone(), stack)]);
        previous
    }

    pub fn set_item_slot_and_drop_when_killed(&self, slot: &EquipmentSlot, stack: ItemStack) {
        self.set_item_slot(slot, stack);
        self.set_guaranteed_drop(slot);
    }

    pub fn first_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.living_entity
            .entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .first()
            .cloned()
    }

    pub fn is_slot_empty(&self, slot: &EquipmentSlot) -> bool {
        self.living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .get(slot)
            .is_none_or(ItemStack::is_empty)
    }

    pub fn read_legacy_saddle(&self, saddled: bool) {
        if saddled && self.is_slot_empty(&EquipmentSlot::SADDLE) {
            self.set_item_slot_and_drop_when_killed(
                &EquipmentSlot::SADDLE,
                ItemStack::new(1, &Item::SADDLE),
            );
        }
    }

    fn write_drop_chances(&self, nbt: &mut NbtCompound) {
        let chances = self
            .living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut compound = NbtCompound::new();
        for (slot, chance) in chances.iter() {
            if *chance != crate::entity::mob::equipment::DEFAULT_EQUIPMENT_DROP_CHANCE {
                compound.put_float(slot.to_name(), *chance);
            }
        }
        if !compound.child_tags.is_empty() {
            nbt.put("drop_chances", pumpkin_nbt::tag::NbtTag::Compound(compound));
        }
    }

    fn read_drop_chances(&self, nbt: &NbtCompound) {
        let mut chances = self
            .living_entity
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        chances.clear();
        let Some(compound) = nbt.get_compound("drop_chances") else {
            return;
        };
        for (name, tag) in &compound.child_tags {
            if let Some(slot) = EquipmentSlot::get_from_name(name)
                && let Some(chance) = tag.extract_float()
            {
                chances.insert(slot.clone(), chance);
            }
        }
    }

    pub(crate) fn finish_removal(&self, mob: &dyn Mob) {
        if !self.removal_cleanup_done.swap(true, Ordering::AcqRel) {
            self.clear_brain_memories();
            mob.on_removed();
        }
    }

    pub(crate) fn clear_brain_memories(&self) {
        self.brain_memory_clear_requested
            .store(true, Ordering::Release);
        self.process_brain_memory_clear();
    }

    fn process_brain_memory_clear(&self) {
        while self.brain_memory_clear_requested.load(Ordering::Acquire) {
            let mut brain = match self.brain.try_lock() {
                Ok(brain) => brain,
                Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return,
            };
            let Some(brain) = brain.as_mut() else {
                return;
            };
            if self.take_brain_memory_clear_request() {
                brain.clear_memories();
            }
        }
    }

    pub(crate) fn take_brain_memory_clear_request(&self) -> bool {
        self.brain_memory_clear_requested.load(Ordering::Acquire)
            && self
                .brain_memory_clear_requested
                .swap(false, Ordering::AcqRel)
    }

    /// Accesses the species' brain, building it on first use.
    /// Neither `make_brain` nor the callback may lock this brain again; Brain callbacks use `BrainTick`.
    /// Reads another mob's brain without building one. A brain busy in its own tick reads as
    /// empty, so a mob checks itself through its `BrainTick` instead.
    pub fn brain_has_memory_value(
        &self,
        id: crate::entity::ai::brain::memory::MemoryModuleId,
    ) -> bool {
        self.brain
            .try_lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|brain| brain.has_memory_value(id)))
            .unwrap_or(false)
    }

    pub fn brain_memory<T: MemoryValue + Clone>(&self, key: MemoryModuleType<T>) -> Option<T> {
        let slot = match self.brain.try_lock() {
            Ok(slot) => slot,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        slot.as_ref().and_then(|brain| brain.get(key).cloned())
    }

    /// Read-only inspection of an already-initialized brain without mutating or drawing RNG.
    /// Returns `None` if the brain is absent, contended, or has pending memory clears.
    pub fn try_with_existing_brain<R>(&self, callback: impl FnOnce(&Brain) -> R) -> Option<R> {
        if self.brain_memory_clear_requested.load(Ordering::Acquire) {
            return None;
        }
        let slot = match self.brain.try_lock() {
            Ok(slot) => slot,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        if self.brain_memory_clear_requested.load(Ordering::Acquire) {
            return None;
        }
        slot.as_ref().map(callback)
    }

    pub fn with_brain<R>(&self, mob: &dyn Mob, callback: impl FnOnce(&mut Brain) -> R) -> R {
        let result = {
            let mut slot = self
                .brain
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let brain = slot.get_or_insert_with(|| mob.make_brain(&PackedMemories::empty()));
            if self.take_brain_memory_clear_request() {
                brain.clear_memories();
            }
            callback(brain)
        };
        self.process_brain_memory_clear();
        result
    }

    /// Installs an already built brain, such as one restored from saved memories.
    pub fn set_brain(&self, brain: Brain) {
        *self
            .brain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(brain);
        self.process_brain_memory_clear();
    }

    /// Vanilla `refreshBrain`: stops running behaviors, then rebuilds the brain from its memories.
    pub fn refresh_brain(&self, mob: &dyn Mob) {
        let world = self.living_entity.entity.world.load_full();
        match self.run_brain_callbacks(mob, &world, Brain::begin_stop) {
            BrainCallbackResult::Complete => {
                self.with_brain(mob, |brain| {
                    let packed = brain.pack();
                    *brain = mob.make_brain(&packed);
                });
            }
            BrainCallbackResult::Interrupted if !self.living_entity.entity.is_removed() => {
                // Retry after the next completed tick in the destination world.
                self.request_refresh_brain();
            }
            _ => {}
        }
    }

    pub fn request_refresh_brain(&self) {
        self.brain_refresh_requested.store(true, Ordering::Release);
    }

    pub fn tick_brain(&self, mob: &dyn Mob) {
        let world = self.living_entity.entity.world.load_full();
        if self.run_brain_callbacks(mob, &world, Brain::begin_tick) == BrainCallbackResult::Complete
            && self.brain_refresh_requested.swap(false, Ordering::AcqRel)
        {
            self.refresh_brain(mob);
        }
    }

    fn run_brain_callbacks(
        &self,
        mob: &dyn Mob,
        world: &Arc<World>,
        begin: fn(&mut Brain, &Arc<World>, &dyn Mob, i64) -> Vec<BrainEffect>,
    ) -> BrainCallbackResult {
        let time = world.get_world_age();
        let (mut effects, mut owner) = self.with_brain(mob, |brain| {
            let effects = begin(brain, world, mob, time);
            (effects, brain.effect_owner().cloned())
        });
        while let Some(current) = owner {
            let owns_effects = |brain: &Brain| {
                brain
                    .effect_owner()
                    .is_some_and(|owner| Arc::ptr_eq(owner, &current))
            };
            let updates = run_brain_effects(effects, mob, world, || {
                self.brain
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(owns_effects)
            });
            let next = self.with_brain(mob, |brain| {
                if !owns_effects(brain) {
                    return Err(BrainCallbackResult::Superseded);
                }
                let Some(updates) = updates else {
                    brain.cancel_callbacks();
                    return Err(BrainCallbackResult::Interrupted);
                };
                let effects = brain
                    .resume_callbacks(world, mob, time, updates)
                    .ok_or(BrainCallbackResult::Superseded)?;
                Ok((effects, brain.effect_owner().cloned()))
            });
            match next {
                Ok(batch) => (effects, owner) = batch,
                Err(result) => return result,
            }
        }
        BrainCallbackResult::Complete
    }

    pub fn write_mob_nbt(&self, mob: &dyn Mob, nbt: &mut NbtCompound) {
        nbt.put_compound(
            "Brain",
            self.with_brain(mob, |brain| brain.pack().into_nbt()),
        );
        nbt.put_bool("CanPickUpLoot", self.can_pick_up_loot());
        nbt.put_bool(
            "PersistenceRequired",
            self.persistence_required.load(Relaxed),
        );
        self.write_drop_chances(nbt);
        self.living_entity.entity.write_leash_data(nbt);
        if self.has_position_target() {
            nbt.put_int("home_radius", self.position_target_range.load(Relaxed));
            nbt.put("home_pos", block_pos_to_tag(self.position_target.load()));
        }
        nbt.put_bool("LeftHanded", self.is_left_handed());
        if let Some(loot_table) = &*self
            .death_loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            nbt.put_string("DeathLootTable", loot_table.clone());
        }
        let death_loot_table_seed = self.death_loot_table_seed.load(Relaxed);
        if death_loot_table_seed != 0 {
            nbt.put_long("DeathLootTableSeed", death_loot_table_seed);
        }
        if self.is_no_ai() {
            nbt.put_bool("NoAI", true);
        }
    }

    pub fn read_mob_nbt(&self, nbt: &NbtCompound) {
        self.set_can_pick_up_loot(nbt.get_bool("CanPickUpLoot").unwrap_or(false));
        self.persistence_required.store(
            nbt.get_bool("PersistenceRequired").unwrap_or(false),
            Relaxed,
        );
        self.read_drop_chances(nbt);
        self.living_entity.entity.read_leash_data(nbt);
        let home_radius = nbt.get_int("home_radius").unwrap_or(-1);
        self.position_target_range.store(home_radius, Relaxed);
        if home_radius >= 0 {
            self.position_target.store(
                nbt.get("home_pos")
                    .and_then(block_pos_from_tag)
                    .unwrap_or(BlockPos::ZERO),
            );
        }
        self.set_left_handed(nbt.get_bool("LeftHanded").unwrap_or(false));
        *self
            .death_loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nbt.get_string("DeathLootTable").map(str::to_owned);
        self.death_loot_table_seed
            .store(nbt.get_long("DeathLootTableSeed").unwrap_or(0), Relaxed);
        self.set_no_ai(nbt.get_bool("NoAI").unwrap_or(false));
        self.living_entity
            .apply_current_equipment_attribute_modifiers();
    }

    pub fn add_goal<G: crate::entity::ai::goal::Goal + 'static>(&self, priority: u8, goal: G) {
        self.goals_selector.add_goal(priority, Box::new(goal));
    }

    pub fn add_target_goal<G: crate::entity::ai::goal::Goal + 'static>(
        &self,
        priority: u8,
        goal: G,
    ) {
        self.target_selector.add_goal(priority, Box::new(goal));
    }

    /// Updates the target used by this mob's AI. Call outside the Brain lock.
    pub fn set_target(&self, target: Option<Arc<dyn EntityBase>>) {
        if self.brain_attack_target_filter.is_some() {
            self.set_brain_target_if(
                target,
                |_| true,
                |brain, target| {
                    Self::store_brain_target(brain, target);
                },
            );
        } else {
            *self
                .target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                target.as_ref().map(Arc::downgrade);
        }
    }

    fn change_brain_target<M: Mob + ?Sized>(
        &self,
        caller: &M,
        target: Option<Arc<dyn EntityBase>>,
        reason: TargetReason,
    ) -> BrainCallbackResult {
        self.change_brain_target_with(caller, target, reason, |brain, target| {
            Self::store_brain_target(brain, target);
        })
    }

    pub(crate) fn set_brain_target_with_expiry<M: Mob + ?Sized>(
        &self,
        caller: &M,
        target: Arc<dyn EntityBase>,
        reason: TargetReason,
        ttl: i64,
        erase_on_set: &[MemoryModuleId],
    ) {
        let proposed_id = target.get_entity().entity_id;
        self.change_brain_target_with(caller, Some(target), reason, |brain, approved| {
            if let Some(approved) = approved {
                for id in erase_on_set {
                    brain.erase(*id);
                }
                brain.attack_target_is_plugin_override =
                    approved.get_entity().entity_id != proposed_id;
                brain.set_with_expiry(types::ATTACK_TARGET, approved, ttl);
            } else {
                brain.erase(types::ATTACK_TARGET.id());
            }
        });
    }

    pub(crate) fn drop_brain_target_then<M: Mob + ?Sized>(
        &self,
        caller: &M,
        reason: TargetReason,
        on_dropped: impl FnOnce(&mut Brain),
    ) {
        self.change_brain_target_with(caller, None, reason, |brain, approved| {
            if brain.keeps_attack_target(approved.as_ref()) {
                return;
            }
            let dropped = approved.is_none();
            Self::store_brain_target(brain, approved);
            if dropped {
                on_dropped(brain);
            }
        });
    }

    fn change_brain_target_with<M: Mob + ?Sized>(
        &self,
        caller: &M,
        target: Option<Arc<dyn EntityBase>>,
        reason: TargetReason,
        apply: impl FnOnce(&mut Brain, Option<Arc<dyn EntityBase>>),
    ) -> BrainCallbackResult {
        let (previous, owner, revision) = {
            let mut slot = self
                .brain
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(brain) = slot.as_mut() else {
                return BrainCallbackResult::Interrupted;
            };
            (
                brain.get(types::ATTACK_TARGET).cloned(),
                brain.identity(),
                brain.attack_target_revision(),
            )
        };
        let previous_id = previous
            .as_ref()
            .map(|target| target.get_entity().entity_id);
        let Ok(target) = resolve_target_change(caller, previous_id, target, reason) else {
            return BrainCallbackResult::Interrupted;
        };
        // A synchronous listener can replace the Brain or set a newer target.
        self.set_brain_target_if(
            target,
            |brain| {
                brain.has_identity(&owner)
                    && brain.attack_target_revision() == revision
                    && match (previous.as_ref(), brain.get(types::ATTACK_TARGET)) {
                        (None, None) => true,
                        (Some(old), Some(current)) => Arc::ptr_eq(old, current),
                        _ => false,
                    }
            },
            apply,
        )
    }

    fn set_brain_target_if(
        &self,
        target: Option<Arc<dyn EntityBase>>,
        owns_target: impl FnOnce(&Brain) -> bool,
        apply: impl FnOnce(&mut Brain, Option<Arc<dyn EntityBase>>),
    ) -> BrainCallbackResult {
        if target
            .as_ref()
            .is_some_and(|target| !self.accepts_target(target.as_ref()))
        {
            return BrainCallbackResult::Interrupted;
        }
        let mut slot = self
            .brain
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(brain) = slot.as_mut() else {
            return BrainCallbackResult::Interrupted;
        };
        if self.living_entity.entity.is_removed() {
            return BrainCallbackResult::Interrupted;
        }
        if !owns_target(brain) {
            return BrainCallbackResult::Superseded;
        }
        apply(brain, target);
        BrainCallbackResult::Complete
    }

    pub(crate) fn store_brain_target(brain: &mut BrainState, target: Option<Arc<dyn EntityBase>>) {
        if let Some(next) = &target
            && brain
                .get(types::ATTACK_TARGET)
                .is_some_and(|old| old.get_entity().entity_id != next.get_entity().entity_id)
        {
            brain.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
        }
        brain.attack_target_is_plugin_override = target.is_some();
        brain.set_optional(types::ATTACK_TARGET, target);
    }

    /// The target, checked again on every read so a player who turns creative is dropped.
    /// Call outside the Brain lock.
    pub fn get_target(&self) -> Option<Arc<dyn EntityBase>> {
        let target = self.stored_target()?;
        self.accepts_target(target.as_ref()).then_some(target)
    }

    fn accepts_target(&self, target: &dyn EntityBase) -> bool {
        EntityPredicate::ExceptCreativeOrSpectator.test(target.get_entity())
            && self.living_entity.can_attack(target)
            && self.brain_attack_target_filter.is_none_or(|filter| {
                filter(target.get_entity().entity_type)
                    && target.get_player().is_none_or(Player::is_valid_mob_target)
                    && Arc::ptr_eq(
                        &self.living_entity.entity.world.load(),
                        &target.get_entity().world.load(),
                    )
            })
    }

    /// Reads the target before eligibility filtering. Call outside the Brain lock.
    pub(crate) fn stored_target(&self) -> Option<Arc<dyn EntityBase>> {
        if self.brain_attack_target_filter.is_some() {
            self.brain
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(|brain| brain.get(types::ATTACK_TARGET).cloned())
        } else {
            self.target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .and_then(Weak::upgrade)
        }
    }

    fn set_mob_flag(&self, flag: u8, value: bool) {
        let old_b = self.mob_flags.load(Ordering::Relaxed);

        let new_b = if value { old_b | flag } else { old_b & !flag };

        if new_b != old_b {
            self.mob_flags.store(new_b, Ordering::Relaxed);

            self.living_entity
                .entity
                .set_synced_data(tracked_data::mob::DATA_MOB_FLAGS_ID, new_b);
        }
    }

    pub fn is_in_love(&self) -> bool {
        self.love_ticks.load(Relaxed) > 0
    }

    pub fn set_love_ticks(&self, ticks: i32, breeder: Option<Uuid>) {
        self.love_ticks.store(ticks, Relaxed);
        self.breeder.store(breeder);
    }

    pub fn reset_love_ticks(&self) {
        self.love_ticks.store(0, Relaxed);
    }

    pub fn is_breeding_ready(&self) -> bool {
        self.living_entity.entity.age.load(Relaxed) == 0
            && self.breeding_cooldown.load(Relaxed) <= 0
    }

    pub fn is_in_attack_range(&self, target: &dyn EntityBase) -> bool {
        is_within_melee_attack_range(self, target, |range| self.get_attack_box(range))
    }

    pub fn is_dark_enough_to_spawn(
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        is_thundering: bool,
    ) -> bool {
        let mut rng = rand::rng();
        let sky_light = world.get_sky_light_level(pos);
        if sky_light > rng.random_range(0..32) {
            return false;
        }

        let dimension = &world.world().dimension;
        let block_light_limit = dimension.monster_spawn_block_light_limit;

        let block_light = world.get_block_light_level(pos);
        if block_light_limit < 15 && block_light > block_light_limit {
            return false;
        }

        let brightness = if is_thundering {
            world.get_raw_brightness(pos, 10)
        } else {
            world.get_max_local_raw_brightness(pos)
        };

        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(rng.random()));
        brightness <= dimension.monster_spawn_light_level.get(&mut random) as u8
    }

    pub fn check_mob_spawn_rules(
        entity_type: &'static EntityType,
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        reason: spawn::EntitySpawnReason,
    ) -> bool {
        reason.is_spawner() || is_valid_spawn_floor(world.get_block_state(&pos.down()), entity_type)
    }

    pub fn check_monster_spawn_rules(
        entity_type: &'static EntityType,
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        is_thundering: bool,
        reason: spawn::EntitySpawnReason,
    ) -> bool {
        if world.world().level_info.load().difficulty == Difficulty::Peaceful {
            return false;
        }

        if !reason.ignores_light_requirements()
            && !Self::is_dark_enough_to_spawn(world, pos, is_thundering)
        {
            return false;
        }

        Self::check_mob_spawn_rules(entity_type, world, pos, reason)
    }

    pub fn check_any_light_monster_spawn_rules(
        entity_type: &'static EntityType,
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        reason: spawn::EntitySpawnReason,
    ) -> bool {
        if world.world().level_info.load().difficulty == Difficulty::Peaceful {
            return false;
        }

        Self::check_mob_spawn_rules(entity_type, world, pos, reason)
    }

    pub fn check_surface_monsters_spawn_rules(
        entity_type: &'static EntityType,
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        is_thundering: bool,
        reason: spawn::EntitySpawnReason,
    ) -> bool {
        Self::check_monster_spawn_rules(entity_type, world, pos, is_thundering, reason)
            && (reason.is_spawner() || world.can_see_sky(pos))
    }

    pub fn check_animal_spawn_rules(
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
        reason: spawn::EntitySpawnReason,
    ) -> bool {
        let below = pos.down();
        world
            .get_block(&below)
            .has_tag(&tag::Block::MINECRAFT_ANIMALS_SPAWNABLE_ON)
            && (reason.ignores_light_requirements() || Self::is_bright_enough_to_spawn(world, pos))
    }

    pub fn is_bright_enough_to_spawn(world: &dyn SpawnRuleLevel, pos: &BlockPos) -> bool {
        world.get_raw_brightness(pos, 0) > 8
    }

    pub fn check_surface_water_animal_spawn_rules(
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
    ) -> bool {
        let sea_level = world.world().sea_level;
        let min_spawn_level = sea_level - 13;
        pos.0.y >= min_spawn_level
            && pos.0.y <= sea_level
            && world
                .get_fluid(&pos.down())
                .has_tag(&tag::Fluid::MINECRAFT_WATER)
            && world.get_block(&pos.up()) == &Block::WATER
    }

    pub fn check_surface_ageable_water_creature_spawn_rules(
        world: &dyn SpawnRuleLevel,
        pos: &BlockPos,
    ) -> bool {
        Self::check_surface_water_animal_spawn_rules(world, pos)
    }

    pub fn try_attack(&self, caller: &dyn EntityBase, target: &dyn EntityBase) -> bool {
        if self.living_entity.dead.load(Relaxed) {
            return false;
        }

        let weapon = self.living_entity.weapon_item(caller);
        let attack_damage = crate::enchantment::EnchantmentHelper::modify_damage_against(
            &weapon,
            self.living_entity
                .get_attribute_value(&Attributes::ATTACK_DAMAGE),
            Some(target.get_entity().entity_type),
        ) as f32;

        let damaged = target.damage_with_context(
            target,
            attack_damage,
            DamageType::MOB_ATTACK,
            None,
            Some(caller),
            Some(caller),
        );

        if damaged {
            // Vanilla `Mob.doHurtTarget` then `LivingEntity.causeExtraKnockback`.
            let knockback = crate::enchantment::EnchantmentHelper::modify_melee_knockback(
                &weapon,
                self.living_entity
                    .get_attribute_value(&Attributes::ATTACK_KNOCKBACK) as f32,
            );
            if knockback > 0.0 && target.get_living_entity().is_some() {
                crate::entity::combat::handle_knockback(
                    caller.get_entity(),
                    target,
                    f64::from(knockback),
                    attack_damage,
                );
            }
            crate::enchantment::EnchantmentHelper::on_post_attack(
                caller,
                target,
                &weapon,
                DamageType::MOB_ATTACK,
            );

            self.living_entity.set_last_hurt_mob(target);
        }

        crate::enchantment::EnchantmentHelper::on_post_piercing_attack(caller, &self.living_entity);

        damaged
    }

    fn get_attack_box(&self, attack_range: f64) -> BoundingBox {
        attack_bounding_box(&self.living_entity.entity, attack_range)
    }

    /// Turns the body toward the target's eyes, at most `y_max` and `x_max` degrees per call.
    pub fn look_at_entity(&self, target: &dyn EntityBase, y_max: f32, x_max: f32) {
        let entity = &self.living_entity.entity;
        let pos = entity.pos.load();
        let target_entity = target.get_entity();
        let target_pos = target_entity.pos.load();
        let xd = target_pos.x - pos.x;
        let zd = target_pos.z - pos.z;
        let yd = if target.get_living_entity().is_some() {
            target_entity.get_eye_y() - entity.get_eye_y()
        } else {
            let bounding_box = target_entity.bounding_box.load();
            f64::midpoint(bounding_box.min.y, bounding_box.max.y) - entity.get_eye_y()
        };
        let sd = xd.hypot(zd);
        let y_rot = (zd.atan2(xd).to_degrees() as f32) - 90.0;
        let x_rot = -(yd.atan2(sd).to_degrees() as f32);
        let rotlerp =
            |from: f32, to: f32, max: f32| from + wrap_degrees(to - from).clamp(-max, max);
        entity
            .pitch
            .store(rotlerp(entity.pitch.load(), x_rot, x_max));
        entity.yaw.store(rotlerp(entity.yaw.load(), y_rot, y_max));
    }

    /// Brightness at the mob's eye (sky and block light) reaches daylight.
    pub fn is_in_daylight(&self) -> bool {
        let entity = &self.living_entity.entity;
        entity
            .world
            .load()
            .get_light_level_dependent_magic_value(&entity.get_eye_pos().to_block_pos())
            >= DAYLIGHT_BRIGHTNESS
    }

    fn transfer_player_leashes(&self, player: &Arc<Player>, can_be_leashed: bool) -> bool {
        let entity = &self.living_entity.entity;
        let player_entity = player.get_entity();
        if !player_entity.is_sneaking() || !can_be_leashed || self.living_entity.is_baby() {
            return false;
        }
        let world = entity.world.load();
        let Some(this) = world.get_entity_by_id(entity.entity_id) else {
            return false;
        };
        let mut any_leashed = false;
        for mob in crate::entity::leashable_in_area(
            &world,
            entity.bounding_box.load().get_center(),
            player_entity.entity_id,
        ) {
            if crate::entity::can_have_a_leash_attached_to(mob.as_ref(), this.as_ref())
                && mob
                    .get_entity()
                    .leash_to_if_held_by(player_entity.entity_id, &this)
            {
                any_leashed = true;
            }
        }
        if any_leashed {
            world.emit_game_event(GameEvent::EntityAction.name(), entity.pos.load());
            world.play_sound(
                Sound::ItemLeadTied,
                SoundCategory::Neutral,
                &entity.pos.load(),
            );
        }
        any_leashed
    }

    fn interact_leash(
        &self,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
        can_be_leashed: bool,
    ) -> Option<bool> {
        let entity = &self.living_entity.entity;

        let holder = entity.get_leash_holder();
        if holder
            .as_ref()
            .is_some_and(|holder| holder.get_entity().entity_id == player.entity_id())
        {
            if !entity.unleash() {
                return Some(false);
            }
            if player.gamemode.load() != pumpkin_util::GameMode::Creative {
                entity.spawn_at_location(ItemStack::new(1, &Item::LEAD));
            }
            emit_entity_interact(entity, player);
            entity.world.load().play_sound(
                Sound::ItemLeadUntied,
                SoundCategory::Neutral,
                &entity.pos.load(),
            );
            return Some(true);
        }

        if item_stack.get_item() == &Item::LEAD
            && can_be_leashed
            && holder
                .as_ref()
                .is_none_or(|holder| holder.get_player().is_none())
        {
            let world = entity.world.load();
            if world
                .get_entity_by_id(entity.entity_id)
                .is_some_and(|this| {
                    crate::entity::can_have_a_leash_attached_to(this.as_ref(), player.as_ref())
                })
            {
                let new_holder: Arc<dyn EntityBase> = player.clone();
                if !entity.fire_leash_event(&new_holder) {
                    return Some(false);
                }
                if entity.has_leash_data() && !entity.drop_leash() {
                    return Some(false);
                }
                if !entity.attach_leash_if_free(&new_holder) {
                    return Some(false);
                }
                if player.gamemode.load() != pumpkin_util::GameMode::Creative {
                    item_stack.decrement(1);
                }
                entity.world.load().play_sound(
                    Sound::ItemLeadTied,
                    SoundCategory::Neutral,
                    &entity.pos.load(),
                );
                return Some(true);
            }
        }

        None
    }

    pub fn check_despawn(&self, mob: &dyn Mob) {
        let entity = &self.living_entity.entity;

        let world = entity.world.load();
        let pos = entity.pos.load();
        let Some(nearest_dist_sq) = world.nearest_player_distance_sq(pos) else {
            return;
        };

        let no_despawn_distance = f64::from(pumpkin_data::entity::MobCategory::NO_DESPAWN_DISTANCE);
        if nearest_dist_sq < no_despawn_distance * no_despawn_distance {
            self.living_entity.no_action_time.store(0, Relaxed);
        }

        if self.persistence_required.load(Relaxed) || mob.requires_custom_persistence() {
            return;
        }

        if (**entity.custom_name.load()).is_some() {
            return;
        }

        // Mobs like a converting zombie villager refuse to despawn (`removeWhenFarAway`).
        if !mob.remove_when_far_away(nearest_dist_sq) {
            return;
        }

        let despawn_distance = f64::from(entity.entity_type.category.despawn_distance);
        if nearest_dist_sq > despawn_distance * despawn_distance {
            mob.get_entity().remove();
            return;
        }

        if self.living_entity.no_action_time.load(Relaxed) > RANDOM_DESPAWN_IDLE_TICKS
            && mob.get_random().random_range(0..RANDOM_DESPAWN_CHANCE) == 0
            && nearest_dist_sq > no_despawn_distance * no_despawn_distance
        {
            mob.get_entity().remove();
        }
    }
}

const RANDOM_DESPAWN_IDLE_TICKS: i32 = 600;
const RANDOM_DESPAWN_CHANCE: u32 = 800;

/// Vanilla `Mob.getAttackBoundingBox` without the ravager shrink.
pub(super) fn attack_bounding_box(entity: &Entity, horizontal_expansion: f64) -> BoundingBox {
    let vehicle_opt = entity.get_vehicle();
    let base_box = vehicle_opt.as_ref().map_or_else(
        || entity.bounding_box.load(),
        |vehicle| {
            let vehicle_box = vehicle.get_entity().bounding_box.load();
            let my_box = entity.bounding_box.load();
            BoundingBox {
                min: Vector3::new(
                    my_box.min.x.min(vehicle_box.min.x),
                    my_box.min.y,
                    my_box.min.z.min(vehicle_box.min.z),
                ),
                max: Vector3::new(
                    my_box.max.x.max(vehicle_box.max.x),
                    my_box.max.y,
                    my_box.max.z.max(vehicle_box.max.z),
                ),
            }
        },
    );
    base_box.expand(horizontal_expansion, 0.0, horizontal_expansion)
}

fn melee_attack_range(mob: &MobEntity) -> (f64, f64) {
    let weapon = mob.living_entity.held_item_from_equipment();
    weapon
        .get_data_component::<AttackRangeImpl>()
        .map_or((DEFAULT_ATTACK_REACH, 0.0), |range| {
            (
                f64::from(range.max_reach * range.mob_factor),
                f64::from(range.min_reach * range.mob_factor),
            )
        })
}

fn is_within_melee_attack_range(
    mob: &MobEntity,
    target: &dyn EntityBase,
    attack_box: impl Fn(f64) -> BoundingBox,
) -> bool {
    let (max_range, min_range) = melee_attack_range(mob);
    let target_hitbox = target.get_entity().get_hitbox();
    attack_box(max_range).intersects(&target_hitbox)
        && (min_range <= 0.0 || !attack_box(min_range).intersects(&target_hitbox))
}

/// Least slippery block in the game data, which lets walking speed up the most.
static LEAST_SLIPPERINESS: LazyLock<f32> = LazyLock::new(|| {
    (0..BlockId::COUNT)
        .filter_map(BlockId::new)
        .map(|id| id.to_block().slipperiness)
        .fold(f32::MAX, f32::min)
});

/// Rolls a gift loot table at the mob and hands each stack a plugin did not cancel to `drop`.
/// Returns whether anything was dropped.
pub(crate) fn drop_from_gift_loot_table(
    mob: &dyn Mob,
    key: &str,
    mut drop: impl FnMut(ItemStack),
) -> bool {
    let entity = mob.get_entity();
    let world = entity.world.load_full();
    let Some(table) = world.get_loot_table(key) else {
        return false;
    };
    let this_entity: &dyn EntityBase = mob;
    let params = crate::world::loot::LootContextParameters {
        world: Some(&world),
        position: Some(entity.pos.load()),
        this_entity: Some(this_entity),
        ..Default::default()
    };
    let drops =
        crate::world::loot::generate_loot_from_handle(&table, mob.get_random().random(), &params);
    let mut dropped = false;
    for stack in drops {
        let mut drop_event =
            crate::plugin::api::events::entity::entity_drop_item::EntityDropItemEvent::new(
                entity.entity_id,
                format!("minecraft:{}", stack.item.registry_key),
                stack.item_count,
            );
        if let Some(server) = world.server.upgrade() {
            drop_event = server.plugin_manager.fire_blocking(&server, drop_event);
        }
        if drop_event.cancelled {
            continue;
        }
        drop(stack);
        dropped = true;
    }
    dropped
}

pub(crate) fn pick_up_nearby_items(mob: &dyn Mob) {
    let living = &mob.get_mob_entity().living_entity;
    let entity = &living.entity;
    let world = entity.world.load();
    if !mob.can_pick_up_loot(None)
        || !living.is_alive()
        || living.dead.load(Relaxed)
        || !world.level_info.load().game_rules.mob_griefing
    {
        return;
    }
    let reach = mob.get_pickup_reach();
    let area = entity.bounding_box.load().expand(reach.x, reach.y, reach.z);
    for candidate in world.get_entities_at_box(&area) {
        let Some(item) = candidate.get_item_entity() else {
            continue;
        };
        if item.get_entity().is_removed() || item.get_pickup_delay() != 0 {
            continue;
        }
        let stack = item
            .get_item_stack()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !stack.is_empty() && mob.wants_to_pick_up(&stack, None) {
            mob.pick_up_item(item);
        }
    }
}

pub(crate) fn has_game_event_listener(mob: &dyn Mob) -> bool {
    let mut listens = false;
    mob.for_each_game_event_listener(&mut |_| listens = true);
    listens
}

/// Links the listener mobs that an entity's game events can reach from anywhere in `moved`:
/// the splash of entering water, plus step, swim and flap when its movement emits events.
pub(crate) fn game_event_listener_links(
    world: &World,
    emits_movement_events: bool,
    moved: &BoundingBox,
    links: &mut Vec<i32>,
) {
    let emitted: &[GameEvent] = if emits_movement_events {
        &[
            GameEvent::Splash,
            GameEvent::Step,
            GameEvent::Swim,
            GameEvent::Flap,
        ]
    } else {
        &[GameEvent::Splash]
    };
    let radius = emitted
        .iter()
        .copied()
        .map(GameEvent::notification_radius)
        .max()
        .unwrap_or(0);
    let area = BoundingBox::new(
        notified_area(moved.min, radius).min,
        notified_area(moved.max, radius).max,
    );
    links.extend(
        world
            .entity_index
            .listeners(&world.entities, area)
            .map(|other| other.get_entity().entity_id),
    );
}

impl MobEntity {
    /// Horizontal and vertical motion bounds for an audited mob tick.
    pub fn audited_motion_bounds(&self, mob: &dyn Mob, speed_modifier: f64) -> (f64, f64) {
        let living = &self.living_entity;
        let entity = &living.entity;
        // `Mob.setSpeed` also sets the forward input to the speed.
        let speed =
            living.get_attribute_value(&Attributes::MOVEMENT_SPEED) * speed_modifier.max(1.0);
        let block_friction = LivingEntity::compute_modified_friction(
            *LEAST_SLIPPERINESS,
            living.get_attribute_value(&Attributes::FRICTION_MODIFIER) as f32,
        );
        let acceleration =
            LivingEntity::friction_influenced_speed(speed, block_friction) * speed.min(1.0);
        let world = entity.world.load();
        let fluid_push = super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let spawns = mob.audited_spawn_distance();
        let horizontal = velocity.x.hypot(velocity.z)
            + acceleration
            + fluid_push
            + spawns
            + super::COLLISION_QUERY_MARGIN;
        let vertical = velocity.y.abs()
            + living.get_jump_velocity(1.0)
            + living.get_attribute_value(&Attributes::GRAVITY)
            + SURFACE_UPWARD_ACCELERATION
            + fluid_push
            + spawns
            // Collision scans include the step-up box, even if no step is taken.
            + f64::from(Entity::max_up_step(mob))
            + super::COLLISION_QUERY_MARGIN;
        (horizontal, vertical)
    }

    fn has_nearby_pickup_item(
        &self,
        mob: &dyn Mob,
        world: &World,
        horizontal: f64,
        vertical: f64,
    ) -> bool {
        if !self.can_pick_up_loot() || !world.level_info.load().game_rules.mob_griefing {
            return false;
        }
        let r = mob.get_pickup_reach();
        let pickup_area = self.living_entity.entity.bounding_box.load().expand(
            horizontal + r.x + 1.0,
            vertical + r.y + 1.0,
            horizontal + r.z + 1.0,
        );
        // Expand search to catch moving items that can travel into `pickup_area` earlier this tick.
        let search_area = pickup_area.expand(4.0, 4.0, 4.0);
        world
            .entity_index
            .query_types_pure(&world.entities, search_area, |ty| ty == &EntityType::ITEM)
            .any(|item| {
                let item_entity = item.get_entity();
                let item_box = item_entity.bounding_box.load();
                if item_box.intersects(&pickup_area) {
                    return true;
                }
                let vel = item_entity.velocity.load();
                let moved_box =
                    item_box.expand(vel.x.abs() + 0.25, vel.y.abs() + 0.25, vel.z.abs() + 0.25);
                moved_box.intersects(&pickup_area)
            })
    }

    /// What this mob can touch next tick, if its species and goals are audited.
    pub fn audited_reach(&self, mob: &dyn Mob) -> Option<AuditedReach> {
        let living = &self.living_entity;
        let entity = &living.entity;
        let equipment_blocks_audit = {
            let equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let main_hand = equipment.get(&EquipmentSlot::MAIN_HAND);
            !equipment.get(&EquipmentSlot::FEET).is_empty()
                || main_hand
                    .get_data_component::<pumpkin_data::data_component_impl::EnchantmentsImpl>()
                    .is_some_and(|ench| !ench.enchantment.is_empty())
                || main_hand
                    .get_data_component::<pumpkin_data::data_component_impl::KineticWeaponImpl>()
                    .is_some()
                || main_hand
                    .get_data_component::<pumpkin_data::data_component_impl::AttackRangeImpl>()
                    .is_some()
        };
        // Effects, enchanted/kinetic weapons, boots and attachments can act outside the audited path.
        if !living
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
            || equipment_blocks_audit
            || entity.has_vehicle()
            || entity.has_passengers()
            || entity.is_leashed()
        {
            return None;
        }
        if let Some(custom) = mob.custom_audited_reach() {
            return Some(custom);
        }
        if !mob.has_audited_tick() {
            return None;
        }

        let mut goals = GoalReach::default();
        GoalSelector::tick_reach(&self.goals_selector, mob, &mut goals)?;
        GoalSelector::tick_reach(&self.target_selector, mob, &mut goals)?;
        if goals.can_knock_back && living.get_attribute_value(&Attributes::ATTACK_KNOCKBACK) > 0.0 {
            return None;
        }
        if self.can_pick_up_loot() {
            let pickup_reach = mob.get_pickup_reach();
            goals.entities = goals
                .entities
                .max(pickup_reach.x.max(pickup_reach.y).max(pickup_reach.z));
        }

        let (route, path_length) = {
            let navigator = self
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let route = navigator
                .get_path()
                .filter(|path| !path.is_done())
                .and_then(|path| {
                    // A stopped goal can leave its faster route active.
                    goals.speed = goals.speed.max(navigator.get_speed_modifier());
                    // Area checked by `shouldRecomputePath`.
                    let end = path.get_end_node()?.pos.0.to_f64();
                    let middle = (end + entity.pos.load()) * 0.5;
                    let radius = (path.get_node_count() - path.get_next_node_index()) as f64 + 1.0;
                    Some(BoundingBox::new(middle, middle).expand(radius, radius, radius))
                });
            (route, f64::from(navigator.max_path_length(living)))
        };

        let (horizontal, vertical) = self.audited_motion_bounds(mob, goals.speed);
        let world = entity.world.load();

        // Pickup follows movement and can replace the equipment checked above.
        if self.has_nearby_pickup_item(mob, &world, horizontal, vertical) {
            return None;
        }

        let mut links = entity_islands::links_of(mob);
        links.extend(goals.links);
        let bounding_box = entity.bounding_box.load();
        let moved = bounding_box.expand(horizontal, vertical, horizontal);
        game_event_listener_links(
            &world,
            mob.movement_emission().emits_events(),
            &moved,
            &mut links,
        );
        let mut reach = AuditedReach {
            bounding_box,
            motion: (horizontal, vertical),
            entities: goals.entities,
            players: goals.players,
            // Searches also check the nodes next to their furthest ones.
            block_reads: (path_length + 1.0).max(goals.block_reads),
            route,
            can_knock_back: goals.can_knock_back,
            changes_blocks: goals.changes_blocks,
            global: false,
            links,
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }
}

pub trait Mob: EntityBase + Send + Sync {
    /// Client-created hitboxes that only participate in spatial queries and interactions.
    fn collect_sub_entities(&self, _parts: &mut Vec<Weak<dyn EntityBase>>) {}

    fn is_sensitive_to_water(&self) -> bool {
        false
    }

    fn is_on_fire(&self) -> bool {
        self.get_entity().is_on_fire()
    }

    /// Brightness at the eyes, from 0 to 1.
    fn get_light_level_dependent_magic_value(&self) -> f32 {
        let entity = self.get_entity();
        entity
            .world
            .load()
            .get_light_level_dependent_magic_value(&entity.get_eye_pos().to_block_pos())
    }

    // TODO: Vanilla gives every entity its own `random = RandomSource.create()`, i.e.
    // `LegacyRandomSource(RandomSupport.generateUniqueSeed())` = `LegacyRand::from_seed(get_seed())`.
    // Move a `Mutex<LegacyRand>` onto `Entity` and return it here instead of the shared `ThreadRng`,
    // so draws match `nextInt(bound)` / `Mth.nextDouble` and stay per entity. Then merge:
    // - per-mob copies of that field: `BreezeEntity::movement_random`, `ShulkerEntity::random`;
    // - one-shot `Xoroshiro::from_seed(get_seed())` sources that stand in for `this.random` /
    //   `entity.getRandom()` (firework rocket, ominous item spawner, sulfur cube, enchantment
    //   effects);
    // - block/world call sites that stand in for `level.random` (barrel, ender chest, dispenser,
    //   saplings, bonemeal placers, sea pickles, loot) should use `World::random` instead.
    // Check each site against the decomp to see whether it draws from the entity or the level.
    fn get_random(&self) -> rand::rngs::ThreadRng {
        rand::rng()
    }

    /// Vanilla `LivingEntity.onClimbable`. Override for spiders (always their climb
    /// flag) and for ghasts / horses / phantoms (never).
    fn on_climbable(&self) -> bool {
        self.get_mob_entity().living_entity.on_climbable()
    }

    /// Vanilla `Mob.getAttackBoundingBox`.
    fn get_attack_bounding_box(&self, horizontal_expansion: f64) -> BoundingBox {
        attack_bounding_box(self.get_entity(), horizontal_expansion)
    }

    /// Vanilla `Mob.isWithinMeleeAttackRange`, using `LivingEntity.getHitbox`.
    fn is_in_attack_range(&self, target: &dyn EntityBase) -> bool {
        is_within_melee_attack_range(self.get_mob_entity(), target, |range| {
            self.get_attack_bounding_box(range)
        })
    }

    /// Whether the species' own tick code stays within the reach `MobEntity` computes.
    fn has_audited_tick(&self) -> bool {
        false
    }

    /// Custom audited reach for brain-driven mobs when safe to bound narrowly.
    fn custom_audited_reach(&self) -> Option<AuditedReach> {
        None
    }

    /// How far outside its box the species' tick code spawns entities this tick.
    fn audited_spawn_distance(&self) -> f64 {
        0.0
    }

    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        self.can_attack_base(target)
    }

    fn can_attack_base(&self, target: &dyn EntityBase) -> bool {
        let target_entity = target.get_entity();
        if target_entity.entity_type == &EntityType::GHAST {
            return false;
        }
        if let Some(tamable) = self.as_tamable()
            && tamable.is_owned_by(&target_entity.entity_uuid)
        {
            return false;
        }
        self.get_mob_entity().living_entity.can_attack(target)
    }

    /// Takes the navigation lock, so callers must not already hold it.
    fn is_navigator_idle(&self) -> bool {
        self.get_mob_entity().steered().navigator().is_idle()
    }

    fn has_line_of_sight(&self, target: &crate::entity::Entity) -> bool {
        let mob_entity = self.get_mob_entity();
        mob_entity
            .sensing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .has_line_of_sight(&mob_entity.living_entity.entity, target)
    }

    fn requires_custom_persistence(&self) -> bool {
        let entity = self.get_entity();
        entity.has_vehicle()
            || entity.is_leashed()
            || self
                .as_raider()
                .is_some_and(raider::Raider::has_active_raid)
    }

    /// Whether daylight burns this mob. Default: entity tag `burn_in_daylight`.
    fn burns_in_daylight(&self) -> bool {
        self.get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_BURN_IN_DAYLIGHT)
    }

    /// Slot whose item shields the mob from the sun and takes the wear instead.
    fn sun_protection_slot(&self) -> EquipmentSlot {
        EquipmentSlot::HEAD
    }

    fn can_be_leashed(&self) -> bool {
        !crate::entity::ai::target_match::TargetMatch::Enemy.matches(self.get_entity().entity_type)
    }

    fn should_stay_close_to_leash_holder(&self) -> bool {
        true
    }

    fn mob_support_quad_leash(&self) -> bool {
        false
    }

    fn mob_support_quad_leash_as_holder(&self) -> bool {
        false
    }

    fn mob_can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        let passengers = self
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        passengers.len() < self.mob_max_passengers()
            && !passengers
                .iter()
                .any(|p| p.get_entity().entity_id == passenger.get_entity().entity_id)
    }

    fn mob_on_passenger_added(&self, _passenger: &dyn EntityBase, _is_first_passenger: bool) {}

    fn mob_on_passenger_removed(&self, _passenger: &dyn EntityBase, _is_last_passenger: bool) {}

    fn mob_notify_leash_holder(&self, _leashed: &dyn EntityBase) {}

    fn mob_leash_snap_distance(&self) -> f64 {
        Entity::LEASH_SNAP_DISTANCE
    }

    fn mob_leash_elastic_distance(&self) -> f64 {
        Entity::LEASH_ELASTIC_DISTANCE
    }

    fn mob_is_flying_vehicle(&self) -> bool {
        false
    }

    fn on_elastic_leash_pull(&self) {}

    fn follow_leash_speed(&self) -> f64 {
        1.0
    }

    fn mob_is_stepping_carefully(&self) -> bool {
        self.get_entity().is_sneaking()
    }

    fn remove_when_far_away(&self, distance_sq: f64) -> bool {
        if self
            .as_raider()
            .is_some_and(raider::Raider::has_active_raid)
        {
            return false;
        }
        if let Some(patrol) = self.as_patrolling_monster() {
            return !patrol.is_patrolling() || distance_sq > 16_384.0;
        }
        self.as_animal().is_none()
    }

    fn get_max_look_yaw_change(&self) -> f32 {
        10.0
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        40.0
    }

    fn get_max_head_rotation(&self) -> f32 {
        75.0
    }

    fn ticks_look_control(&self) -> bool {
        true
    }

    fn ticks_body_rotation(&self) -> bool {
        true
    }

    fn tick_body_rotation(&self, mob: &dyn Mob) {
        self.get_mob_entity()
            .body_rotation_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .client_tick(mob);
    }

    fn sanitize_scale(&self, scale: f32) -> f32 {
        scale
    }

    /// Vanilla `LookControl.resetXRotOnTick`: the look control levels the pitch each tick.
    fn look_resets_pitch(&self) -> bool {
        true
    }

    fn get_mob_entity(&self) -> &MobEntity;

    fn is_mob_immobile(&self) -> bool {
        self.get_mob_entity().living_entity.is_dead_or_dying()
    }

    /// See [`EntityBase::dismount_location_for_passenger`]: the `Animal` and `AbstractHorse`
    /// rules for those, on top for other mobs.
    fn mob_dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        let entity = self.get_entity();
        if self.as_abstract_horse().is_some() {
            crate::entity::dismount_helper::horse_dismount_location(entity, passenger)
        } else if self.as_animal().is_some() {
            crate::entity::dismount_helper::animal_dismount_location(entity, passenger)
        } else {
            crate::entity::dismount_helper::vehicle_top(entity)
        }
    }

    /// See [`EntityBase::passenger_attachment_point`].
    fn mob_passenger_attachment_point(
        &self,
        _passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        None
    }

    fn mob_vehicle_attachment_point(&self, _vehicle: &dyn EntityBase) -> Option<Vector3<f64>> {
        None
    }

    fn mob_on_rider_positioned(&self, _passenger: &dyn EntityBase) {}

    fn mob_consume_sound(&self, _stack: &ItemStack) -> Option<pumpkin_data::sound::Sound> {
        None
    }

    fn mob_hurt_gear_slots(&self, _gear: GearDamage) -> &'static [EquipmentSlot] {
        &[]
    }

    fn mob_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        let first = self.get_mob_entity().first_passenger()?;
        self.mob_rider_controller(first)
    }

    fn saddled_controlling_passenger(
        &self,
        steering_item: Option<&Item>,
    ) -> Option<Arc<dyn EntityBase>> {
        let first = self.get_mob_entity().first_passenger()?;
        let Some(player) = first.get_player() else {
            return self.mob_rider_controller(first);
        };
        let steers = self.is_saddled()
            && steering_item.is_none_or(|item| {
                let inventory = player.inventory();
                inventory.held_item().item == item || inventory.off_hand_item().item == item
            });
        steers.then_some(first)
    }

    fn mob_rider_controller(&self, first: Arc<dyn EntityBase>) -> Option<Arc<dyn EntityBase>> {
        (!self.get_mob_entity().is_no_ai()
            && first.get_mob().is_some()
            && first.can_control_vehicle())
        .then_some(first)
    }

    fn omnidirectional_air_mover(&self) -> bool {
        false
    }

    /// Extra check a random teleport target must pass for this mob.
    fn can_randomly_teleport_to(&self, _x: f64, _y: f64, _z: f64) -> bool {
        true
    }

    /// Whether a piercing weapon (spear) skips this mob; invulnerable mobs by default.
    fn deflection(&self, _projectile: &dyn EntityBase) -> ProjectileDeflection {
        default_deflection(&self.get_mob_entity().living_entity.entity)
    }

    fn projectile_receives_side_effects_on_hit(&self, _was_hurt: bool) -> bool {
        true
    }

    fn is_invulnerable_to_piercing_weapon(&self) -> bool {
        self.get_entity().invulnerable.load(Ordering::Relaxed)
    }

    fn mob_max_up_step(&self) -> Option<f32> {
        None
    }

    fn mob_can_freeze(&self) -> bool {
        true
    }

    fn mob_bedrock_identifier(&self) -> Option<&'static str> {
        None
    }

    /// Unified mob metadata abstraction. When implemented, both Java and Bedrock
    /// spawn metadata are generated automatically.
    fn mob_metadata(&self) -> Option<MobMetadata> {
        let is_saddled = self.is_saddled();
        let is_no_ai = self.get_mob_entity().is_no_ai();
        if !is_saddled && !is_no_ai {
            return None;
        }
        let mut meta = MobMetadata::new();
        if is_saddled {
            meta = meta.saddled(true);
        }
        if is_no_ai {
            meta = meta.no_ai(true);
        }
        Some(meta)
    }

    /// Metadata which must accompany this mob whenever it is spawned for a Java client.
    fn mob_java_spawn_metadata(&self, version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        self.mob_metadata()
            .and_then(|m| m.to_java_spawn_metadata(version))
    }

    /// Metadata which must accompany this mob whenever it is spawned for a Bedrock client.
    fn mob_bedrock_spawn_metadata(
        &self,
    ) -> Option<pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList> {
        self.mob_metadata().map(|m| m.to_bedrock_actor_data())
    }

    /// Current properties for a new Bedrock observer, indexed by the login schema.
    fn mob_bedrock_properties(
        &self,
    ) -> pumpkin_protocol::bedrock::client::set_actor_data::PropertySyncData {
        pumpkin_protocol::bedrock::client::set_actor_data::PropertySyncData::default()
    }

    fn get_trading_player(&self) -> Option<Arc<Player>> {
        None
    }

    fn clear_trading_player(&self) {}

    fn get_path_aware_entity(&self) -> Option<&dyn PathAwareEntity> {
        None
    }

    fn get_item_steerable(&self) -> Option<&dyn crate::entity::item_steerable::ItemSteerable> {
        None
    }

    fn can_use_non_melee_weapon(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn can_use_slot(&self, _slot: &EquipmentSlot) -> bool {
        true
    }

    fn is_equippable_in_slot(&self, stack: &ItemStack, slot: &EquipmentSlot) -> bool {
        equipment::is_equippable_in_slot(self.get_entity().entity_type, stack, slot)
            && self.can_use_slot(slot)
    }

    fn equip_body_armor(&self, player: &Arc<Player>, stack: &mut ItemStack) {
        let mob = self.get_mob_entity();
        let living = &mob.living_entity;
        let equipped = stack.copy_with_count(1);
        {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if equipment
                .equipment
                .get(&EquipmentSlot::BODY)
                .is_some_and(|item| {
                    !item.is_empty() && self.is_equippable_in_slot(item, &EquipmentSlot::BODY)
                })
            {
                return;
            }
            equipment.put(&EquipmentSlot::BODY, equipped.clone());
        };
        mob.set_guaranteed_drop(&EquipmentSlot::BODY);
        stack.decrement_unless_creative(player.gamemode.load(), 1);
        let equip_sound = equipped
            .get_data_component::<EquippableImpl>()
            .and_then(|equippable| equippable.equip_sound.clone());
        living.send_equipment_changes(&[(EquipmentSlot::BODY, equipped)]);
        let entity = self.get_entity();
        let world = entity.world.load();
        if let Some(sound) = equip_sound
            && !entity.is_silent()
        {
            world.play_sound_event(&sound, self.sound_source(), &entity.pos.load());
        }
    }

    fn is_saddled(&self) -> bool {
        self.get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .get(&EquipmentSlot::SADDLE)
            .is_some_and(|saddle| {
                !saddle.is_empty() && self.is_equippable_in_slot(saddle, &EquipmentSlot::SADDLE)
            })
    }

    fn get_equip_sound(&self, _slot: &EquipmentSlot) -> Option<pumpkin_data::sound::Sound> {
        None
    }

    fn can_shear_equipment(&self, _player: &Player) -> bool {
        !self.get_entity().has_passengers()
    }

    /// Returns `None` without shearable equipment and `Some(false)` when plugins cancel.
    fn attempt_to_shear_equipment(
        &self,
        player: &Arc<Player>,
        shears: &mut ItemStack,
        hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        let mob_entity = self.get_mob_entity();
        let living = &mob_entity.living_entity;
        let creative = player.gamemode.load() == pumpkin_util::GameMode::Creative;
        let sheared = {
            let equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            [
                EquipmentSlot::MAIN_HAND,
                EquipmentSlot::OFF_HAND,
                EquipmentSlot::FEET,
                EquipmentSlot::LEGS,
                EquipmentSlot::CHEST,
                EquipmentSlot::HEAD,
                EquipmentSlot::BODY,
                EquipmentSlot::SADDLE,
            ]
            .into_iter()
            .find_map(|slot| {
                let stack = equipment.equipment.get(&slot)?;
                let shearing_sound = stack
                    .get_data_component::<EquippableImpl>()
                    .filter(|equippable| equippable.can_be_sheared && *equippable.slot == slot)?
                    .shearing_sound
                    .clone();
                (creative || !prevents_armor_change(stack))
                    .then(|| (slot, stack.clone(), shearing_sound))
            })
        };
        let (slot, stack, shearing_sound) = sheared?;

        let entity = &living.entity;
        let world = entity.world.load();
        if let Some(server) = world.server.upgrade() {
            let mut event = PlayerShearEntityEvent {
                player: player.clone(),
                entity_id: entity.entity_id,
                hand: hand.packet_id(),
                cancelled: false,
            };
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return Some(false);
            }
        }

        let _ = player.damage_held_stack(shears, 1, hand);
        mob_entity.set_item_slot(&slot, ItemStack::EMPTY.clone());
        world.emit_game_event_with_context(
            GameEvent::Shear.name(),
            entity.pos.load(),
            &crate::world::game_event::GameEventContext::new(Some(player.as_ref()), None),
        );
        let item_id = stack.item.registry_key.to_string();
        let dropped = !stack.is_empty() && !stack.is_broken();
        entity.spawn_at_location_with_offset(stack, super::average_passenger_attachment(self));
        if dropped {
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerShearedEquipment {
                    entity_type: format!("minecraft:{}", entity.entity_type.resource_name),
                    item_id,
                },
            );
        }
        if let Some(shearing_sound) = &shearing_sound
            && !entity.is_silent()
        {
            world.play_sound_event(shearing_sound, self.mob_sound_source(), &entity.pos.load());
        }
        Some(true)
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        let entity = self.get_entity();
        !level.contains_any_liquid(entity.bounding_box.load())
            && level.world().is_unobstructed(entity)
    }

    fn check_spawn_rules(&self, level: &dyn SpawnRuleLevel) -> bool {
        self.get_walk_target_value_in(&self.get_entity().block_pos.load(), level) >= 0.0
    }

    /// Per-mob tick hook called each tick before AI runs. Override for mob-specific logic.
    fn mob_tick(&self, _caller: &dyn EntityBase) {}

    fn mob_max_air_supply(&self) -> i32 {
        crate::entity::breath::MAX_AIR
    }

    fn mob_decrease_air_supply(&self, current: i32) -> i32 {
        let oxygen_bonus = self
            .get_mob_entity()
            .living_entity
            .get_attribute_value(&Attributes::OXYGEN_BONUS);
        if oxygen_bonus <= 0.0 || self.get_random().random::<f64>() < 1.0 / (oxygen_bonus + 1.0) {
            current.wrapping_sub(1)
        } else {
            current
        }
    }

    fn mob_increase_air_supply(&self, current: i32) -> i32 {
        current
            .wrapping_add(crate::entity::breath::AIR_RECOVERY_RATE)
            .min(self.mob_max_air_supply())
    }

    fn can_breathe_underwater(&self) -> bool {
        self.get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_CAN_BREATHE_UNDER_WATER)
    }

    fn mob_is_pushed_by_fluids(&self) -> bool {
        true
    }

    fn can_stand_on_fluid(&self, _fluid: &pumpkin_data::fluid::Fluid) -> bool {
        false
    }

    fn liquid_collision_shape(&self) -> Option<BoundingBox> {
        None
    }

    fn pushes_entities(&self) -> bool {
        true
    }

    /// See [`EntityBase::sound_source`].
    fn mob_sound_source(&self) -> SoundCategory {
        self.get_entity().entity_type.sound_source
    }

    /// See [`EntityBase::is_flapping`].
    fn mob_is_flapping(&self) -> bool {
        false
    }

    fn default_can_use_portal(&self) -> bool {
        let entity = self.get_entity();
        !entity.is_removed()
            && !entity.has_vehicle()
            && self.get_mob_entity().living_entity.is_alive()
            && entity.pose.load() != pumpkin_data::entity::EntityPose::Sleeping
    }

    /// See [`EntityBase::can_use_portal`].
    fn mob_can_use_portal(&self) -> bool {
        self.default_can_use_portal()
    }

    /// See [`EntityBase::is_affected_by_blocks`].
    fn mob_is_affected_by_blocks(&self) -> bool {
        self.get_entity().is_affected_by_blocks()
    }

    /// See [`EntityBase::on_flap`].
    fn mob_on_flap(&self) {}

    /// See [`EntityBase::play_step_sound`].
    fn mob_next_step(&self) -> f32 {
        self.get_entity().default_next_step()
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, state: &BlockState) {
        self.play_block_step_sound(state);
    }

    /// See [`EntityBase::get_swim_sound`].
    fn mob_get_swim_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.swim_sound
    }

    /// See [`EntityBase::play_swim_sound`].
    fn mob_play_swim_sound(&self, volume: f32) {
        self.play_default_swim_sound(volume);
    }

    fn before_mob_ai_step(&self) {}

    /// Returns false while an entity's required world data is still loading.
    fn prepare_mob_tick(&self) -> bool {
        true
    }

    fn mob_ai_step(&self) {}

    /// Return true when the mob replaces the entire living entity AI step.
    fn override_ai_step(&self) -> bool {
        false
    }

    fn mob_can_hit(&self) -> bool {
        true
    }

    fn mob_kill(&self, caller: &dyn EntityBase) {
        caller.damage(caller, f32::MAX, DamageType::GENERIC_KILL);
    }

    fn ticks_navigation(&self) -> bool {
        true
    }

    fn ticks_move_control(&self) -> bool {
        true
    }

    fn ticks_jump_control(&self) -> bool {
        true
    }

    fn mob_accepts_push_impulses(&self) -> bool {
        true
    }

    fn conservative_block_read_radius(&self) -> f64 {
        0.0
    }

    fn fluid_jump_velocity(&self) -> f64 {
        if self
            .get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .can_float()
        {
            0.04
        } else {
            0.3
        }
    }

    fn tick_jump_control(&self, jump: bool) {
        self.get_mob_entity()
            .living_entity
            .jumping
            .store(jump, std::sync::atomic::Ordering::SeqCst);
    }

    fn jump_power_multiplier(&self) -> f32 {
        1.0
    }

    fn on_jump_from_ground(&self) {}

    /// Vanilla `jumpInLiquid`. Only fluids above the jump threshold count.
    fn jump_in_liquid(&self, velocity: &mut Vector3<f64>, _only_lava: bool) {
        velocity.y += self.fluid_jump_velocity();
    }

    fn travel_in_water(&self, caller: &dyn EntityBase, gravity: f64, falling: bool) {
        self.get_mob_entity()
            .living_entity
            .travel_in_water(caller, gravity, falling);
    }

    fn mob_travel_in_fluid(&self, _caller: &dyn EntityBase) {}

    fn post_tick(&self) {}

    fn base_tick(&self) {}

    fn travel(&self, _caller: &dyn EntityBase) -> bool {
        false
    }

    fn can_hold_item(&self, _stack: &ItemStack) -> bool {
        true
    }

    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        self.can_hold_item(stack)
    }

    fn get_pickup_reach(&self) -> Vector3<f64> {
        MobEntity::ITEM_PICKUP_REACH
    }

    fn pick_up_item(&self, item: &crate::entity::item::ItemEntity) {
        if let Some(raider) = self.as_raider()
            && raider::try_pick_up_raid_banner(raider, item)
        {
            return;
        }
        equipment::pick_up_item_as_equipment(self, item);
    }

    fn can_pick_up_loot(&self, _brain: Option<&crate::entity::ai::brain::BrainState>) -> bool {
        self.get_mob_entity().can_pick_up_loot()
    }

    /// Must not change over the mob's life: the entity index caches which mobs listen.
    fn for_each_game_event_listener(
        &self,
        _visit: &mut dyn FnMut(&dyn crate::world::game_event::GameEventListener),
    ) {
    }

    fn has_global_tick_reach(&self) -> bool {
        false
    }

    /// Remote writes another entity can trigger, even while this mob is idle.
    fn passive_block_writes(&self) -> Option<crate::world::entity_islands::PassiveBlockWrites> {
        None
    }

    /// Plugin listeners that can act outside this mob's planned reach.
    fn requires_serial_tick(&self, _plugins: &crate::plugin::PluginManager) -> bool {
        false
    }

    /// Retained entities accessed regardless of their distance from the mob.
    fn tick_links(&self) -> Vec<i32> {
        Vec::new()
    }

    /// Additional player search range for the conservative island bound.
    fn player_tick_range(&self) -> f64 {
        0.0
    }

    /// Movement before normal travel that the conservative island bound must include.
    fn additional_tick_movement(&self) -> f64 {
        0.0
    }

    fn mob_considers_entity_as_ally(
        &self,
        _other: &dyn EntityBase,
        _brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> Option<bool> {
        None
    }

    fn pre_drop_death_loot(&self) {}

    fn drop_inventory(&self) {}

    fn can_dispenser_equip_into_slot(&self, _slot: &EquipmentSlot) -> bool {
        self.get_mob_entity().can_pick_up_loot()
    }

    fn cause_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        self.get_mob_entity().living_entity.cause_fall_damage(
            caller,
            fall_distance,
            damage_modifier,
            damage_type,
        )
    }

    fn calculate_fall_damage(&self, fall_distance: f64, damage_modifier: f32) -> i32 {
        self.get_mob_entity()
            .living_entity
            .base_fall_damage(fall_distance, damage_modifier)
    }

    fn should_check_fall_damage(&self) -> bool {
        true
    }

    fn ignores_block_triggers(&self) -> bool {
        false
    }

    fn on_changed_block(&self, _pos: BlockPos) {}

    /// Releases pending chunk requests while the mob is outside simulation distance.
    fn release_chunk_tickets(&self) {}

    fn on_removed(&self) {}

    /// Runs when the mob dies, before the death effects, where vanilla subclasses override `die`.
    fn on_die(&self, _source: Option<&dyn EntityBase>) {}

    fn get_preferred_weapon_type(&self) -> Option<&'static pumpkin_data::tag::Tag> {
        None
    }

    fn set_inventory_slot(&self, _slot: usize, _stack: ItemStack) -> bool {
        false
    }

    fn can_replace_current_item(
        &self,
        new_item: &ItemStack,
        current_item: &ItemStack,
        slot: &EquipmentSlot,
    ) -> bool {
        equipment::can_replace_current_item(
            self.get_mob_entity(),
            self.get_preferred_weapon_type(),
            new_item,
            current_item,
            slot,
        )
    }

    /// Called before damage is applied. Return `false` to cancel the damage entirely.
    /// Used by endermen to dodge projectiles via teleportation.
    fn pre_damage(&self, _damage_type: DamageType, _source: Option<&dyn EntityBase>) -> bool {
        true
    }

    fn pre_damage_with_context(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.pre_damage(damage_type, source)
    }

    fn mob_can_be_seen_as_enemy(&self) -> bool {
        true
    }

    /// Called after the damage events accept a hit, before shields and the hurt cooldown.
    fn on_damage_attempt(&self, _damage_type: DamageType, _cause: Option<&dyn EntityBase>) {}

    fn on_damage_attempt_with_context(
        &self,
        damage_type: DamageType,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) {
        self.on_damage_attempt(damage_type, cause);
    }

    fn on_damage(&self, _damage_type: DamageType, _source: Option<&dyn EntityBase>) {}

    fn on_damage_with_context(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.on_damage(damage_type, source);
        true
    }

    /// Vanilla `LivingEntity.actuallyHurt`: armor, absorption and health. A mob that overrides it
    /// calls `LivingEntity::actually_hurt` first, like `super.actuallyHurt` in vanilla. Animals lose
    /// their love mode first, as in vanilla `Animal.actuallyHurt`.
    fn actually_hurt(
        &self,
        caller: &dyn EntityBase,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        damage: f32,
    ) {
        if self.as_animal().is_some() {
            self.get_mob_entity().reset_love_ticks();
        }
        self.get_mob_entity().living_entity.actually_hurt(
            caller,
            damage_type,
            source,
            cause,
            damage,
        );
    }

    /// Called after the base damage attempt, whether or not it applied damage.
    fn post_damage_with_context(
        &self,
        _damage_type: DamageType,
        _source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) {
    }

    fn on_attack(&self, _target: &dyn EntityBase) {}

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        // Damage attribution needs the living attacker, not just its entity data.
        let attacker = self
            .get_mob()
            .map_or(self.get_entity() as &dyn EntityBase, |mob| mob);
        self.get_mob_entity().try_attack(attacker, target)
    }

    /// Called on a melee attacker when `defender` blocks the hit with an item (e.g. a shield).
    fn blocked_by_item(&self, _defender: &dyn EntityBase) {}

    /// Updates goal control flags based on vehicle and controlling passenger.
    fn update_control_flags(&self) {
        let no_controller = self
            .get_controlling_passenger()
            .is_none_or(|passenger| passenger.get_mob().is_none());
        let mob_entity = self.get_mob_entity();
        let not_in_boat = mob_entity
            .living_entity
            .entity
            .get_vehicle()
            .is_none_or(|vehicle| !(vehicle.as_ref() as &dyn std::any::Any).is::<BoatEntity>());
        let goals = &mob_entity.goals_selector;
        goals.set_control_enabled(Controls::MOVE, no_controller);
        goals.set_control_enabled(Controls::LOOK, no_controller);
        goals.set_control_enabled(Controls::JUMP, no_controller && not_in_boat);
    }

    fn do_push(&self, _entity: &Arc<dyn EntityBase>) {}

    /// See [`EntityBase::push`].
    fn mob_push(&self, entity: &dyn EntityBase) {
        crate::entity::push_entity(self, entity);
    }

    // Only the blanket EntityBase implementation calls these hooks. Keep
    // them off the Mob trait object used by native plugins.
    fn mob_ignore_explosion(&self, _explosion: &crate::world::Explosion<'_>, _world: &World) -> bool
    where
        Self: Sized,
    {
        false
    }

    fn mob_dampens_vibrations(&self) -> bool
    where
        Self: Sized,
    {
        false
    }

    /// See [`EntityBase::is_invulnerable_to`].
    fn mob_is_invulnerable_to(
        &self,
        damage_type: &DamageType,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.get_entity().is_invulnerable_to(damage_type, cause)
    }

    /// Runs before the normal damage path; `Some` ends the damage with that result.
    fn mob_hurt_server(
        &self,
        _amount: f32,
        _damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) -> Option<bool> {
        None
    }

    /// Some bosses advance a separate timer during base tick, before the AI step.
    fn uses_default_death_timer(&self) -> bool {
        true
    }

    /// Returns true when the mob handles its own death animation and removal.
    fn mob_tick_death(&self, _death_time: u8) -> bool {
        false
    }

    /// Number of death-animation ticks during which travel continues.
    fn mob_death_animation_ticks(&self) -> u8 {
        20
    }

    /// Lets a mob replace the default knockback; true when it applied its own.
    fn mob_knockback(
        &self,
        _power: f64,
        _x: f64,
        _z: f64,
        _source: Option<&Entity>,
        _damage: f32,
        _comes_from_effect: bool,
    ) -> bool {
        false
    }

    // getArrow in vanilla, lets skeletons change the arrow before it's shot
    fn get_arrow(&self, arrow: ArrowEntity) -> ArrowEntity {
        arrow
    }

    fn on_eating_grass(&self) {}

    fn modify_incoming_damage(&self, amount: f32, _damage_type: DamageType) -> f32 {
        amount
    }

    fn can_attack_with_owner(&self, _target: &dyn EntityBase, _owner: &dyn EntityBase) -> bool {
        true
    }

    fn get_mob_gravity(&self) -> f64 {
        self.get_mob_entity().living_entity.get_gravity()
    }

    fn get_mob_y_velocity_drag(&self) -> Option<f64> {
        None
    }

    fn as_ageable(&self) -> Option<&dyn crate::entity::ageable::AgeableMob> {
        None
    }

    /// turns the mob into a baby. False when it has no baby form.
    fn spawn_as_baby(&self) -> bool {
        self.as_ageable().is_some_and(|ageable| {
            ageable.set_baby(true);
            ageable.is_baby()
        })
    }

    fn as_custom_sound(&self) -> Option<&dyn crate::entity::custom_sound::CustomSound> {
        None
    }

    fn get_ambient_sound(&self) -> Option<pumpkin_data::sound::Sound> {
        None
    }

    fn get_ambient_sound_interval(&self) -> i32 {
        if self.as_animal().is_some() {
            crate::entity::passive::animal::DEFAULT_AMBIENT_SOUND_INTERVAL
        } else {
            MobEntity::DEFAULT_AMBIENT_SOUND_INTERVAL
        }
    }

    fn play_ambient_sound(&self) {
        if let Some(sound) = self.get_ambient_sound() {
            self.make_sound(sound);
        }
    }

    fn make_sound(&self, sound: pumpkin_data::sound::Sound) {
        let custom_sound = self.as_custom_sound();
        let living_entity = &self.get_mob_entity().living_entity;
        living_entity.make_sound(
            sound,
            custom_sound.map_or_else(
                || self.sound_source(),
                crate::entity::custom_sound::CustomSound::sound_category,
            ),
            custom_sound.map_or(1.0, crate::entity::custom_sound::CustomSound::sound_volume),
            custom_sound.map_or_else(
                || living_entity.get_pitch(),
                crate::entity::custom_sound::CustomSound::voice_pitch,
            ),
        );
    }

    fn reset_ambient_sound_time(&self) {
        self.get_mob_entity()
            .ambient_sound_time
            .store(-self.get_ambient_sound_interval(), Relaxed);
    }

    fn tick_ambient_sound(&self) {
        let mob = self.get_mob_entity();
        if mob.living_entity.is_alive()
            && self.get_random().random_range(0..1000)
                < mob.ambient_sound_time.fetch_add(1, Relaxed)
        {
            self.reset_ambient_sound_time();
            self.play_ambient_sound();
        }
    }

    fn as_schooling_fish(
        &self,
    ) -> Option<&dyn crate::entity::passive::abstract_schooling_fish::AbstractSchoolingFish> {
        None
    }

    fn as_bucketable(&self) -> Option<&dyn crate::entity::bucketable::Bucketable> {
        None
    }

    fn as_cube_mob(&self) -> Option<&dyn cube_mob::CubeMob> {
        None
    }

    fn as_fish(&self) -> Option<&dyn crate::entity::passive::abstract_fish::AbstractFish> {
        None
    }

    fn as_animal(&self) -> Option<&dyn crate::entity::passive::animal::Animal> {
        None
    }

    fn as_shearable(&self) -> Option<&dyn crate::entity::shearable::Shearable> {
        None
    }

    fn as_abstract_horse(
        &self,
    ) -> Option<&dyn crate::entity::passive::abstract_horse::AbstractHorse> {
        None
    }

    /// How much this mob likes standing on `pos`, used to rank stroll candidates.
    /// Whether a random target position is safe to path to.
    fn is_stable_destination(&self, world: &World, pos: &BlockPos) -> bool {
        self.get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_stable_destination(world, pos)
    }

    fn get_walk_target_value(&self, pos: &BlockPos) -> f32 {
        let world = self.get_entity().world.load();
        self.get_walk_target_value_in(pos, world.as_ref())
    }

    fn get_walk_target_value_in(&self, pos: &BlockPos, level: &dyn SpawnRuleLevel) -> f32 {
        if let Some(animal) = self.as_animal() {
            return animal.animal_walk_target_value(pos, level);
        }
        if self.is_monster_class() {
            return monster_walk_target_value(level, pos);
        }
        0.0
    }

    fn get_walk_target_value_with_brain(
        &self,
        pos: &BlockPos,
        level: &dyn SpawnRuleLevel,
        _brain: Option<&BrainState>,
    ) -> f32 {
        self.get_walk_target_value_in(pos, level)
    }

    fn as_tamable(&self) -> Option<&dyn crate::entity::passive::tamable::TamableAnimal> {
        None
    }

    fn as_cat(&self) -> Option<&crate::entity::passive::cat::CatEntity> {
        None
    }

    fn as_patrolling_monster(&self) -> Option<&dyn patrol::PatrollingMonster> {
        None
    }

    fn as_raider(&self) -> Option<&dyn raider::Raider> {
        None
    }

    fn as_zombie(&self) -> Option<&zombie::ZombieEntityBase> {
        None
    }

    fn as_strider(&self) -> Option<&crate::entity::passive::strider::StriderEntity> {
        None
    }

    fn on_offspring_spawned_from_egg(&self, _spawner: &Player, _offspring: &dyn Mob) {}

    /// Runs after this mob was positioned on its vehicle.
    fn mob_ride_tick(&self) {}

    /// Whether a riding player can trigger a mount jump or dash (`PlayerRideableJumping.canJump`).
    fn mob_can_jump(&self) -> bool {
        self.as_abstract_horse()
            .is_some_and(crate::entity::passive::abstract_horse::AbstractHorse::can_jump)
    }

    /// Server side of `PlayerRideableJumping.handleStartJump`.
    fn mob_handle_start_jump(&self, jump_scale: i32) {
        if let Some(horse) = self.as_abstract_horse() {
            horse.handle_start_jump(jump_scale);
        }
    }

    /// Opens the mob's mount inventory screen (`HasCustomInventoryScreen`).
    fn mob_open_custom_inventory_screen(&self, player: &Arc<Player>) -> bool {
        if let Some(horse) = self.as_abstract_horse() {
            horse.open_custom_inventory_screen(player);
            return true;
        }
        false
    }

    /// How much faster a spear rider charges on this mount.
    fn charge_speed_modifier(&self) -> f32 {
        1.0
    }

    /// Whether this monster keeps `player` from sleeping nearby.
    fn is_preventing_player_rest(&self, _player: &dyn EntityBase) -> bool {
        true
    }

    /// Called on the entity credited with a kill; `false` skips the victim's death loot.
    fn killed_entity(&self, _killed: &dyn EntityBase) -> bool {
        true
    }

    /// Must return `Some(self)` for every `NeutralMob` implementor. Not compiler-enforced.
    fn as_neutral(&self) -> Option<&dyn neutral::NeutralMob> {
        None
    }

    /// How this mob treats players by default. Derived, no per-mob data.
    fn temperament(&self) -> Temperament {
        Temperament::classify(
            self.as_neutral().is_some(),
            self.get_entity().entity_type.category,
        )
    }

    fn as_iron_golem(&self) -> Option<&crate::entity::passive::iron_golem::IronGolemEntity> {
        None
    }

    fn as_crossbow_attack_mob(&self) -> Option<&dyn crossbow_attack_mob::CrossbowAttackMob> {
        None
    }

    fn as_hoglin(&self) -> Option<&crate::entity::mob::hoglin::HoglinEntity> {
        None
    }

    fn as_piglin(&self) -> Option<&crate::entity::mob::piglin::PiglinEntity> {
        None
    }

    /// Resolves the actual mount target before riding starts (e.g., baby piglin stacking).
    fn resolve_ride_target(&self, vehicle: Arc<dyn EntityBase>) -> Arc<dyn EntityBase> {
        vehicle
    }

    /// Vanilla `Mob.finalizeSpawn`, run before the mob enters the world on spawns that
    /// vanilla finalizes. Overrides call `finalize_spawn_base` first. Riders queued with
    /// `add_pending_rider` are added by the world together with the mob.
    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: crate::entity::mob::spawn::EntitySpawnReason,
        group_data: Option<spawn::SpawnGroupData>,
    ) -> Option<spawn::SpawnGroupData> {
        self.default_finalize_spawn(world, group_data)
    }

    /// The part of `finalize_spawn` that reads the biome, for spawns made while the chunk is
    /// still being generated and `World::get_biome` cannot see it.
    fn finalize_spawn_in_biome(&self, _biome: &'static pumpkin_data::chunk::Biome) {}

    /// The `finalize_spawn` of mobs without their own, for overrides that extend it.
    fn default_finalize_spawn(
        &self,
        world: &Arc<World>,
        group_data: Option<spawn::SpawnGroupData>,
    ) -> Option<spawn::SpawnGroupData> {
        let entity = self.get_entity();
        if equipment::EQUIPMENT_REGISTRY
            .get(entity.entity_type.resource_name)
            .is_some_and(|def| def.can_pick_up_loot)
        {
            let difficulty = equipment::RegionalDifficulty::at(world, entity.pos.load());
            self.get_mob_entity().set_can_pick_up_loot(
                rand::random::<f32>()
                    < MobEntity::MAX_PICKUP_LOOT_CHANCE * difficulty.special_multiplier,
            );
        }
        self.finalize_spawn_super(group_data)
    }

    fn finalize_spawn_super(
        &self,
        group_data: Option<spawn::SpawnGroupData>,
    ) -> Option<spawn::SpawnGroupData> {
        if let Some(ageable) = self.as_ageable() {
            return ageable.finalize_ageable_spawn(group_data);
        }
        self.get_mob_entity().finalize_spawn_base();
        group_data
    }

    fn is_max_group_size_reached(&self, _group_size: i32) -> bool {
        false
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        if rand::random::<f32>()
            < MobEntity::MAX_WEARING_ARMOR_CHANCE * difficulty.special_multiplier
        {
            let mut armor_type = rand::random_range(0..3);
            for _ in 1..=3 {
                if rand::random::<f32>() < MobEntity::WEARING_ARMOR_UPGRADE_MATERIAL_CHANCE {
                    armor_type += 1;
                }
            }

            let partial_chance = if difficulty.base_difficulty == Difficulty::Hard {
                0.1f32
            } else {
                0.25f32
            };

            let living = &self.get_mob_entity().living_entity;
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut first = true;

            for slot in &MobEntity::EQUIPMENT_POPULATION_ORDER {
                let current = equipment.get(slot);
                if !first && rand::random::<f32>() < partial_chance {
                    break;
                }
                first = false;
                if current.is_empty()
                    && let Some(item) = MobEntity::get_equipment_for_slot(slot, armor_type)
                {
                    equipment.put(slot, ItemStack::new(1, item));
                }
            }
        }
    }

    fn populate_default_equipment_enchantments(
        &self,
        difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        self.enchant_spawned_weapon(difficulty);
        for slot in &MobEntity::EQUIPMENT_POPULATION_ORDER {
            self.enchant_spawned_armor(slot, difficulty);
        }
    }

    fn enchant_spawned_weapon(
        &self,
        difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        self.enchant_spawned_equipment(
            &EquipmentSlot::MAIN_HAND,
            MobEntity::MAX_ENCHANTED_WEAPON_CHANCE,
            difficulty,
        );
    }

    fn enchant_spawned_armor(
        &self,
        slot: &EquipmentSlot,
        difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        self.enchant_spawned_equipment(slot, MobEntity::MAX_ENCHANTED_ARMOR_CHANCE, difficulty);
    }

    fn enchant_spawned_equipment(
        &self,
        slot: &EquipmentSlot,
        chance: f32,
        difficulty: &crate::entity::mob::equipment::RegionalDifficulty,
    ) {
        let living = &self.get_mob_entity().living_entity;
        let mut equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stack) = equipment.equipment.get_mut(slot)
            && !stack.is_empty()
            && rand::random::<f32>() < chance * difficulty.special_multiplier
        {
            crate::entity::mob::equipment::apply_vanilla_enchantments(
                stack,
                slot,
                difficulty.special_multiplier,
            );
        }
    }

    /// Runs after navigation and before the movement controls, where vanilla ticks a mob's brain.
    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {}

    /// Builds this mob's brain from its saved memories; goal mobs keep the brain-dead default.
    fn make_brain(&self, _packed: &PackedMemories) -> Brain {
        Brain::default()
    }

    fn mob_write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn mob_read_nbt(&self, _nbt: &NbtCompound) {}

    /// Hook called when a custom name is applied to this mob (vanilla `Entity.setCustomName`).
    fn on_custom_name_changed(&self, _name: &pumpkin_util::text::TextComponent) {}

    fn mob_remove_nbt(&self, _removed: &[Box<str>]) {}

    /// Drops a target the mob is not allowed to attack, such as a creative player.
    fn as_valid_target(&self, target: Option<Arc<dyn EntityBase>>) -> Option<Arc<dyn EntityBase>> {
        let target = target?;
        if !EntityPredicate::ExceptCreativeOrSpectator.test(target.get_entity()) {
            return None;
        }
        self.can_attack(target.as_ref()).then_some(target)
    }

    /// Set or clear the mob's target through `EntityTargetEvent`.
    /// Returns `false` if a listener vetoes, invalidates or supersedes the change.
    fn set_mob_target(&self, target: Option<Arc<dyn EntityBase>>, reason: TargetReason) -> bool {
        let mob = self.get_mob_entity();
        if mob.brain_attack_target_filter.is_some() {
            return mob.change_brain_target(self, target, reason) == BrainCallbackResult::Complete;
        }
        let previous_id = mob.get_target().map(|target| target.get_entity().entity_id);
        let Ok(target) = resolve_target_change(self, previous_id, target, reason) else {
            return false;
        };
        self.apply_mob_target(target);
        true
    }

    /// Stores an approved target. Override for side effects of a target change.
    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        self.get_mob_entity().set_target(target);
    }

    fn mob_interact(&self, _player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        false
    }

    fn mob_interact_with_hand(
        &self,
        _player: &Arc<Player>,
        _item_stack: &mut ItemStack,
        _hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        None
    }

    /// Fires `EntityTameEvent` for a successful taming roll. `false`: a plugin refused.
    fn approve_taming(&self, player: &Arc<Player>) -> bool {
        let mob = self.get_mob_entity();
        let Some(server) = mob.living_entity.entity.world.load().server.upgrade() else {
            return true;
        };
        let mut event = crate::plugin::api::events::entity::entity_tame::EntityTameEvent::new(
            mob.living_entity.entity.entity_id,
            player.clone(),
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        !event.cancelled
    }

    /// Called on a newborn for each online player who fed its parents. Foxes trust them.
    fn on_bred_by(&self, _player: Uuid) {}

    /// Fires `EntityBreedEvent` before the child spawns. `None`: a plugin cancelled,
    /// else the experience to drop.
    fn approve_breeding(&self, father_id: i32, child_id: i32, experience: i32) -> Option<i32> {
        let mob = self.get_mob_entity();
        let Some(server) = mob.living_entity.entity.world.load().server.upgrade() else {
            return Some(experience);
        };
        let mut event = crate::plugin::api::events::entity::entity_breed::EntityBreedEvent::new(
            father_id,
            mob.living_entity.entity.entity_id,
            child_id,
            experience,
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        (!event.cancelled).then_some(event.experience)
    }

    fn dye(
        &self,
        color: crate::plugin::api::events::entity::entity_dye::DyeColor,
        player: Option<&Arc<Player>>,
    ) {
        let mob = self.get_mob_entity();
        let event = crate::plugin::api::events::entity::entity_dye::EntityDyeEvent::new(
            mob.living_entity.entity.entity_id,
            color,
            player.cloned(),
        );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    /// Fires `EntityEnterLoveModeEvent`. `None`: a plugin cancelled, else the love ticks.
    fn approve_love(&self, human_entity_id: Option<i32>, ticks_in_love: i32) -> Option<i32> {
        let mob = self.get_mob_entity();
        let Some(server) = mob.living_entity.entity.world.load().server.upgrade() else {
            return Some(ticks_in_love);
        };
        let mut event = crate::plugin::api::events::entity::entity_enter_love_mode::EntityEnterLoveModeEvent::new(
            mob.living_entity.entity.entity_id,
            human_entity_id,
            ticks_in_love,
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        (!event.cancelled).then_some(event.ticks_in_love)
    }

    fn transform(&self, new_entity_id: i32, transform_reason: String) {
        let mob = self.get_mob_entity();
        let event = crate::plugin::api::events::entity::entity_transform::EntityTransformEvent::new(
            mob.living_entity.entity.entity_id,
            new_entity_id,
            transform_reason,
        );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    fn break_door(&self, block_pos: BlockPos) {
        let mob = self.get_mob_entity();
        let event =
            crate::plugin::api::events::entity::entity_break_door::EntityBreakDoorEvent::new(
                mob.living_entity.entity.entity_id,
                block_pos,
            );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    fn enter_block(&self, block_pos: BlockPos) {
        let mob = self.get_mob_entity();
        let event =
            crate::plugin::api::events::entity::entity_enter_block::EntityEnterBlockEvent::new(
                mob.living_entity.entity.entity_id,
                block_pos,
            );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    fn interact(&self, block_pos: BlockPos) {
        let mob = self.get_mob_entity();
        let event = crate::plugin::api::events::entity::entity_interact::EntityInteractEvent::new(
            mob.living_entity.entity.entity_id,
            block_pos,
        );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    fn place_block(&self, block_pos: BlockPos, block_name: String) {
        let mob = self.get_mob_entity();
        let event = crate::plugin::api::events::entity::entity_place::EntityPlaceEvent::new(
            mob.living_entity.entity.entity_id,
            block_pos,
            block_name,
        );
        if let Some(server) = mob.living_entity.entity.world.load().server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    fn mob_player_collision(&self, _player: &Arc<Player>) {}

    fn mob_receives_player_touch(&self) -> bool {
        false
    }

    fn get_owner_uuid(&self) -> Option<Uuid> {
        self.as_tamable()
            .and_then(crate::entity::passive::tamable::TamableAnimal::get_owner)
    }

    /// The sitting pose, see [`Self::ordered_to_sit`] for the command.
    fn is_sitting(&self) -> bool {
        self.as_tamable()
            .is_some_and(crate::entity::passive::tamable::TamableAnimal::is_in_sitting_pose)
    }

    fn ordered_to_sit(&self) -> bool {
        self.as_tamable()
            .is_some_and(crate::entity::passive::tamable::TamableAnimal::is_ordered_to_sit)
    }

    fn is_tamed(&self) -> bool {
        self.as_tamable()
            .is_some_and(crate::entity::passive::tamable::TamableAnimal::is_tame)
    }

    /// Experience before the equipment bonus.
    fn xp_reward(&self) -> u32 {
        self.get_entity().entity_type.experience_reward
    }

    fn get_base_experience_reward(&self) -> u32 {
        // The extracted value is a single roll for animals.
        if self.as_animal().is_some() {
            return crate::entity::passive::animal::experience_reward(self);
        }
        let xp_reward = self.xp_reward();
        if xp_reward == 0 {
            return 0;
        }
        let living = &self.get_mob_entity().living_entity;
        let drop_chances = living
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut rng = self.get_random();
        let mut result = xp_reward;
        for slot in &EXPERIENCE_EQUIPMENT_SLOTS {
            let drop_chance = drop_chances
                .get(slot)
                .copied()
                .unwrap_or(equipment::DEFAULT_EQUIPMENT_DROP_CHANCE);
            if !equipment.get(slot).is_empty() && drop_chance <= 1.0 {
                result += 1 + rng.random_range(0..3);
            }
        }
        result
    }

    /// Vanilla `instanceof Monster`. No ageable mob is one, which keeps zombie horses
    /// and camel husks out despite their category. Monster category mobs that extend
    /// `Mob` or `AbstractGolem` instead (ghast, phantom, shulker, ender dragon, slimes)
    /// override this.
    fn is_monster_class(&self) -> bool {
        self.as_ageable().is_none()
            && self.get_entity().entity_type.category == &pumpkin_data::entity::MobCategory::MONSTER
    }

    /// Vanilla `shouldDropLoot`: monsters ignore the baby check.
    fn should_drop_loot(&self) -> bool {
        let living = &self.get_mob_entity().living_entity;
        if self.is_monster_class() {
            living
                .entity
                .world
                .load()
                .level_info
                .load()
                .game_rules
                .mob_drops
        } else {
            living.should_drop_loot()
        }
    }

    /// Vanilla `shouldDropExperience`: monsters always, others only as adults.
    fn should_drop_experience(&self) -> bool {
        self.is_monster_class() || self.get_mob_entity().living_entity.should_drop_experience()
    }

    fn mob_get_component(
        &self,
        _component: pumpkin_data::data_component::DataComponent,
    ) -> Option<Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>> {
        None
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        let is_baby = entity.age.load(std::sync::atomic::Ordering::Relaxed) < 0;
        if is_baby {
            entity.set_synced_data(tracked_data::ageable_mob::DATA_BABY_ID, true);
        }
    }

    fn mob_set_variant_name(&self, _name: &str) {}
    fn mob_apply_implicit_component(
        &self,
        _component: pumpkin_data::data_component::DataComponent,
        _value: &str,
    ) {
    }
    fn mob_set_sound_variant_name(&self, _name: &str) {}

    fn mob_can_push(&self) -> bool {
        true
    }

    fn mob_on_started_riding(&self) {}

    fn mob_on_stopped_riding(&self) {}

    fn mob_is_pushable(&self) -> bool {
        self.get_mob_entity()
            .living_entity
            .can_be_pushed(Mob::on_climbable(self))
    }

    fn mob_is_collidable(&self, _entity: Option<&dyn EntityBase>) -> bool {
        false
    }

    fn mob_max_passengers(&self) -> usize {
        1
    }

    fn can_push_entity(&self, _other: &dyn EntityBase) -> bool {
        true
    }

    fn can_fly_to_owner(&self) -> bool {
        false
    }

    fn mob_on_lightning_strike(
        &self,
        caller: &dyn EntityBase,
        lightning: &crate::entity::lightning::LightningBoltEntity,
    ) {
        self.get_mob_entity()
            .living_entity
            .on_lightning_strike(caller, lightning);
    }
}
impl<T: Mob + Send + 'static> EntityBase for T {
    fn is_stepping_carefully(&self) -> bool {
        self.mob_is_stepping_carefully()
    }

    fn is_pushed_by_fluids(&self) -> bool {
        self.mob_is_pushed_by_fluids()
    }

    fn can_be_seen_as_enemy(&self) -> bool {
        self.mob_can_be_seen_as_enemy() && self.is_visible_and_vulnerable()
    }

    fn sound_source(&self) -> SoundCategory {
        self.mob_sound_source()
    }

    fn next_step(&self) -> f32 {
        self.mob_next_step()
    }

    fn play_step_sound(&self, pos: &BlockPos, state: &BlockState) {
        self.mob_play_step_sound(pos, state);
    }

    fn is_flapping(&self) -> bool {
        self.mob_is_flapping()
    }

    fn can_use_portal(&self) -> bool {
        self.mob_can_use_portal()
    }

    fn is_affected_by_blocks(&self) -> bool {
        self.mob_is_affected_by_blocks()
    }

    fn on_flap(&self) {
        self.mob_on_flap();
    }

    fn get_swim_sound(&self) -> Option<Sound> {
        self.mob_get_swim_sound()
    }

    fn play_swim_sound(&self, volume: f32) {
        self.mob_play_swim_sound(volume);
    }

    fn get_mob(&self) -> Option<&dyn Mob> {
        Some(self)
    }

    fn on_remove(&self, _reason: crate::entity::RemovalReason) {
        if let Some(cube) = self.as_cube_mob() {
            cube_mob::split_on_removal(cube);
        }
    }

    fn on_started_riding(&self) {
        self.mob_on_started_riding();
    }

    fn on_stopped_riding(&self) {
        self.mob_on_stopped_riding();
    }

    fn is_pushable(&self) -> bool {
        self.mob_is_pushable()
    }

    fn is_collidable(&self, entity: Option<&dyn EntityBase>) -> bool {
        self.mob_is_collidable(entity)
    }

    fn max_passengers(&self) -> usize {
        self.mob_max_passengers()
    }

    fn on_climbable(&self) -> bool {
        Mob::on_climbable(self)
    }

    fn support_quad_leash(&self) -> bool {
        self.mob_support_quad_leash()
    }

    fn support_quad_leash_as_holder(&self) -> bool {
        self.mob_support_quad_leash_as_holder()
    }

    fn push(&self, entity: &dyn EntityBase) {
        self.mob_push(entity);
    }

    fn can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        self.mob_can_add_passenger(passenger)
    }

    fn on_passenger_added(&self, passenger: &dyn EntityBase, is_first_passenger: bool) {
        self.mob_on_passenger_added(passenger, is_first_passenger);
    }

    fn on_passenger_removed(&self, passenger: &dyn EntityBase, is_last_passenger: bool) {
        self.mob_on_passenger_removed(passenger, is_last_passenger);
    }

    fn notify_leash_holder(&self, leashed: &dyn EntityBase) {
        self.mob_notify_leash_holder(leashed);
    }

    fn leash_snap_distance(&self) -> f64 {
        self.mob_leash_snap_distance()
    }

    fn is_flying_vehicle(&self) -> bool {
        self.mob_is_flying_vehicle()
    }

    fn leash_elastic_distance(&self) -> f64 {
        self.mob_leash_elastic_distance()
    }

    fn on_lightning_strike(
        &self,
        caller: &dyn EntityBase,
        lightning: &crate::entity::lightning::LightningBoltEntity,
    ) {
        self.mob_on_lightning_strike(caller, lightning);
    }

    fn get_item_steerable(&self) -> Option<&dyn crate::entity::item_steerable::ItemSteerable> {
        Mob::get_item_steerable(self)
    }

    fn get_component(
        &self,
        component: pumpkin_data::data_component::DataComponent,
    ) -> Option<Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>> {
        self.mob_get_component(component)
    }

    fn init_data_tracker(&self) {
        self.mob_init_data_tracker();
        let world = self.get_mob_entity().living_entity.entity.world.load();
        crate::entity::mob::equipment::equip_mob_on_spawn(self as &dyn EntityBase, &world);
    }

    fn set_variant_name(&self, name: &str) {
        self.mob_set_variant_name(name);
    }

    fn apply_implicit_component(
        &self,
        component: pumpkin_data::data_component::DataComponent,
        value: &str,
    ) {
        self.mob_apply_implicit_component(component, value);
    }

    fn set_sound_variant_name(&self, name: &str) {
        self.mob_set_sound_variant_name(name);
    }

    #[allow(clippy::too_many_lines)]
    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let mob_entity = self.get_mob_entity();
        mob_entity.process_navigation_updates();
        mob_entity.tick_leash(self);
        sun_burn::tick(self);

        if mob_entity.breeding_cooldown.load(Relaxed) > 0 {
            mob_entity.breeding_cooldown.fetch_sub(1, Relaxed);
        }

        if self.as_animal().is_some() && self.as_ageable().is_some_and(|a| a.get_age() != 0) {
            mob_entity.reset_love_ticks();
        }

        if mob_entity.love_ticks.load(Relaxed) > 0 {
            let ticks = mob_entity.love_ticks.fetch_sub(1, Relaxed);
            if ticks % 10 == 0 {
                let entity = &mob_entity.living_entity.entity;
                let pos = entity.pos.load();
                let world = entity.world.load();
                world.spawn_particle(
                    pos + Vector3::new(0.0, f64::from(entity.height()) + 0.5, 0.0),
                    Vector3::new(0.5, 0.5, 0.5),
                    1.0,
                    1,
                    pumpkin_data::particle::Particle::Heart,
                );
            }
        }

        mob_entity.check_despawn(self);
        if mob_entity.living_entity.entity.is_removed() || !self.prepare_mob_tick() {
            return;
        }

        if let Some(neutral) = self.as_neutral()
            && !neutral.updates_anger_in_ai_step()
        {
            neutral.update_persistent_anger();
        }

        self.mob_tick(caller);
        if mob_entity.living_entity.entity.is_removed() {
            return;
        }

        if let Some(raider) = self.as_raider() {
            raider::tick_raider(raider);
        }
        mob_entity.living_entity.tick(caller, server);
        self.post_tick();
        if mob_entity.living_entity.entity.tick_count.load(Relaxed)
            % MobEntity::CONTROL_FLAGS_UPDATE_INTERVAL
            == 0
        {
            self.update_control_flags();
        }
    }

    fn kill(&self, caller: &dyn EntityBase) {
        self.mob_kill(caller);
    }

    fn can_hit(&self) -> bool {
        self.mob_can_hit()
    }

    fn deflection(&self, projectile: &dyn EntityBase) -> ProjectileDeflection {
        Mob::deflection(self, projectile)
    }

    fn projectile_receives_side_effects_on_hit(&self, was_hurt: bool) -> bool {
        Mob::projectile_receives_side_effects_on_hit(self, was_hurt)
    }

    fn ignore_explosion(&self, explosion: &crate::world::Explosion<'_>, world: &World) -> bool {
        self.mob_ignore_explosion(explosion, world)
    }

    fn dampens_vibrations(&self) -> bool {
        self.mob_dampens_vibrations()
    }

    fn is_invulnerable_to(
        &self,
        damage_type: &DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.mob_is_invulnerable_to(damage_type, source, cause)
    }

    fn damage_with_context(
        &self,
        caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if let Some(hurt) = self.mob_hurt_server(amount, damage_type, position, source, cause) {
            return hurt;
        }
        // pre_damage hook: allows mobs to dodge/cancel damage (e.g. enderman projectile dodge)
        if !self.pre_damage_with_context(damage_type, source, cause) {
            return false;
        }
        // Mob-specific damage modifier (e.g. shulker armor when closed).
        let amount = self.modify_incoming_damage(amount, damage_type);
        let damaged = self.get_mob_entity().living_entity.damage_with_context(
            caller,
            amount,
            damage_type,
            position,
            source,
            cause,
        );
        self.post_damage_with_context(damage_type, source, cause);
        if damaged {
            if let Some(raider) = self.as_raider() {
                raider::on_raider_damaged(raider, cause.or(source));
            }
            return self.on_damage_with_context(damage_type, source, cause);
        }
        damaged
    }

    fn interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        let interacted = self.mob_interact(player, item_stack)
            || self
                .as_ageable()
                .is_some_and(|ageable| ageable.ageable_interact(player, item_stack));
        if interacted {
            emit_entity_interact(self.get_entity(), player);
        }
        interacted
    }

    fn interact_with_hand(
        &self,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
        hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        let entity = self.get_entity();
        if !self.get_mob_entity().living_entity.is_alive() {
            return Some(false);
        }
        if item_stack.item == &Item::NAME_TAG
            && entity.entity_type.saveable
            && item_stack
                .get_data_component::<pumpkin_data::data_component_impl::CustomNameImpl>()
                .is_some()
        {
            let world = entity.world.load();
            let server = world.server.upgrade()?;
            let target = world.get_entity_by_id(entity.entity_id)?;
            server
                .item_registry
                .get_pumpkin_item(item_stack.item.id)?
                .use_on_entity(item_stack, player, target);
            emit_entity_interact(entity, player);
            return Some(true);
        }
        if self
            .get_mob_entity()
            .transfer_player_leashes(player, self.can_be_leashed())
        {
            return Some(true);
        }
        if let Some(handled) = super::interact_with_shears(self, player, item_stack, hand) {
            return Some(handled);
        }
        if let Some(handled) =
            self.get_mob_entity()
                .interact_leash(player, item_stack, self.can_be_leashed())
        {
            return Some(handled);
        }
        let interacted = self.mob_interact_with_hand(player, item_stack, hand)?;
        if interacted {
            emit_entity_interact(entity, player);
        }
        Some(interacted)
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        self.mob_player_collision(player);
    }

    fn receives_player_touch(&self) -> bool {
        self.mob_receives_player_touch()
    }

    fn get_entity(&self) -> &Entity {
        &self.get_mob_entity().living_entity.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.get_mob_entity().living_entity)
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn is_in_love(&self) -> bool {
        self.get_mob_entity().is_in_love()
    }

    fn is_breeding_ready(&self) -> bool {
        self.get_mob_entity().is_breeding_ready()
    }

    fn reset_love(&self) {
        self.get_mob_entity().reset_love_ticks();
    }

    fn set_breeding_cooldown(&self, ticks: i32) {
        if let Some(ageable) = self.as_ageable() {
            ageable.set_age(ticks);
        } else {
            self.get_mob_entity()
                .breeding_cooldown
                .store(ticks, Relaxed);
        }
    }

    fn is_panicking(&self) -> bool {
        self.get_path_aware_entity()
            .is_some_and(PathAwareEntity::is_panicking)
            || self
                .get_mob_entity()
                .goals_selector
                .is_running::<EscapeDangerGoal>()
            || self
                .get_mob_entity()
                .brain_has_memory_value(crate::entity::ai::brain::memory::types::IS_PANICKING.id())
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        self.get_mob_entity().write_mob_nbt(self, nbt);
        if let Some(ageable) = self.as_ageable() {
            ageable.write_ageable_nbt(nbt);
        }
        if let Some(animal) = self.as_animal() {
            animal.write_animal_nbt(nbt);
        }
        if let Some(tamable) = self.as_tamable() {
            tamable.write_tamable_nbt(nbt);
        }
        if let Some(neutral) = self.as_neutral() {
            neutral.write_anger_nbt(nbt);
        }
        if let Some(cube) = self.as_cube_mob() {
            cube_mob::write_cube_mob_nbt(cube, nbt);
        }
        self.mob_write_nbt(nbt);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.get_mob_entity().read_mob_nbt(nbt);
        if let Some(brain) = nbt.get_compound("Brain") {
            let rebuilt = self.make_brain(&PackedMemories::from_nbt(brain));
            self.get_mob_entity().set_brain(rebuilt);
        }
        if let Some(ageable) = self.as_ageable() {
            ageable.read_ageable_nbt(nbt);
        }
        if let Some(animal) = self.as_animal() {
            animal.read_animal_nbt(nbt);
        }
        if let Some(tamable) = self.as_tamable() {
            tamable.read_tamable_nbt(nbt);
        }
        if let Some(neutral) = self.as_neutral() {
            neutral.read_anger_nbt(nbt);
        }
        if let Some(cube) = self.as_cube_mob() {
            cube_mob::read_cube_mob_nbt(cube, nbt);
        }
        self.mob_read_nbt(nbt);
    }

    fn remove_custom_nbt(&self, removed: &[Box<str>]) {
        self.mob_remove_nbt(removed);
    }

    fn get_gravity(&self) -> f64 {
        self.get_mob_gravity()
    }

    fn get_y_velocity_drag(&self) -> Option<f64> {
        self.get_mob_y_velocity_drag()
    }

    fn is_flutterer(&self) -> bool {
        self.omnidirectional_air_mover()
    }

    fn is_immobile(&self) -> bool {
        self.is_mob_immobile()
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.mob_controlling_passenger()
    }

    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        self.mob_dismount_location_for_passenger(passenger)
    }

    fn passenger_attachment_point(
        &self,
        passenger: &dyn EntityBase,
        index: usize,
    ) -> Option<Vector3<f64>> {
        self.mob_passenger_attachment_point(passenger, index)
    }

    fn hurt_gear_slots(&self, gear: GearDamage) -> &'static [EquipmentSlot] {
        self.mob_hurt_gear_slots(gear)
    }

    fn vehicle_attachment_point(&self, vehicle: &dyn EntityBase) -> Option<Vector3<f64>> {
        self.mob_vehicle_attachment_point(vehicle)
    }

    fn on_rider_positioned(&self, passenger: &dyn EntityBase) {
        self.mob_on_rider_positioned(passenger);
    }

    fn get_experience_reward(&self, _killer: Option<&dyn EntityBase>) -> u32 {
        // TODO: apply enchantment processing like in vanilla
        Mob::get_base_experience_reward(self)
    }

    fn should_drop_loot(&self) -> bool {
        Mob::should_drop_loot(self)
    }

    fn should_drop_experience(&self) -> bool {
        Mob::should_drop_experience(self)
    }

    fn get_base_experience_reward(&self) -> u32 {
        Mob::get_base_experience_reward(self)
    }
}

#[expect(dead_code)]
const DEFAULT_PATHFINDING_FAVOR: f32 = 0.0;

pub trait PathAwareEntity: Mob + Send + Sync {
    fn get_pathfinding_favor(&self, _block_pos: BlockPos, _world: Arc<World>) -> f32 {
        0.0
    }

    // TODO: missing SpawnReason attribute
    fn can_spawn(&self, world: Arc<World>) -> bool {
        self.get_pathfinding_favor(
            self.get_mob_entity().living_entity.entity.block_pos.load(),
            world,
        ) >= 0.0
    }

    fn is_navigation(&self) -> bool {
        !self.get_mob_entity().steered().navigator().is_idle()
    }

    // TODO: implement
    fn is_panicking(&self) -> bool {
        false
    }
}

pub trait RangedAttackMob: Mob + Send + Sync {
    fn perform_ranged_attack(&self, target: &Arc<dyn EntityBase>, power: f32);
}

fn emit_entity_interact(entity: &Entity, player: &Arc<Player>) {
    entity.world.load().emit_game_event_with_context(
        GameEvent::EntityInteract.name(),
        entity.pos.load(),
        &crate::world::game_event::GameEventContext::new(Some(player.as_ref()), None),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_util::math::vector3::Vector3;

    use super::Mob;
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::zombie::zombie::ZombieEntity;
    use crate::entity::{Entity, EntityBase};
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    use super::{Brain, MobEntity, TargetReason, types};
    use crate::entity::ai::brain::{activity::ActivityData, behavior::start_attacking};
    use crate::entity::ai::test_support::server;
    use crate::plugin::{
        BoxFuture, EventRwHandler,
        api::events::{EventPriority, entity::entity_target::EntityTargetEvent},
    };
    use crate::server::Server;
    use pumpkin_data::{dimension::Dimension, environment_attribute::Activity};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct BrainMob(MobEntity);
    impl Mob for BrainMob {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.0
        }
    }

    struct ReviewTarget {
        actor: Arc<BrainMob>,
        candidate_id: i32,
        redirect_to: Arc<dyn EntityBase>,
        calls: AtomicUsize,
    }
    impl EventRwHandler<EntityTargetEvent> for ReviewTarget {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert_eq!(event.reason, TargetReason::ClosestEntity);
                assert_eq!(event.target_id, Some(self.candidate_id));
                match self.calls.fetch_add(1, Ordering::Relaxed) {
                    0 => event.cancelled = true,
                    1 => event.target_id = Some(self.redirect_to.get_entity().entity_id),
                    2 | 5 => self.actor.0.set_target(Some(self.redirect_to.clone())),
                    3 | 6 => self.actor.0.set_target(None),
                    7 => {
                        self.actor.0.set_target(None);
                        self.actor.0.set_target(Some(self.redirect_to.clone()));
                    }
                    _ => {
                        let mut replacement = Brain::default();
                        replacement.register_memory(types::ATTACK_TARGET.id());
                        replacement.register_memory(types::LAST_SLEPT.id());
                        replacement.set(types::LAST_SLEPT, 123);
                        self.actor.0.set_brain(replacement);
                    }
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn brain_target_events_can_veto_redirect_and_replace_the_brain() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut body = MobEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::ZOMBIE,
        ));
        body.brain_attack_target_filter = Some(|_| true);
        let actor = Arc::new(BrainMob(body));
        let candidate = zombie(&world, 64.0);
        let candidate_id = candidate.get_entity().entity_id;
        let proposed = candidate.clone();
        let redirected = zombie(&world, 64.0);
        let redirect_to = redirected.get_entity().entity_id;
        world.add_entity_silent(redirected.clone());
        let mut brain = Brain::default();
        brain.add_activity(ActivityData::with_priority_start(
            Activity::Core,
            0,
            vec![Box::new(start_attacking::create_with_reason(
                |_| true,
                move |_| Some(candidate.clone()),
                |_| TargetReason::ClosestEntity,
            ))],
        ));
        brain.set(types::CANT_REACH_WALK_TARGET_SINCE, 7);
        actor.0.set_brain(brain);
        let listener = Arc::new(ReviewTarget {
            actor: actor.clone(),
            candidate_id,
            redirect_to: redirected,
            calls: AtomicUsize::new(0),
        });
        server
            .plugin_manager
            .register_blocking::<EntityTargetEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        actor.0.tick_brain(actor.as_ref());
        actor.0.with_brain(actor.as_ref(), |brain| {
            assert!(brain.get(types::ATTACK_TARGET).is_none());
            assert_eq!(brain.get(types::CANT_REACH_WALK_TARGET_SINCE), Some(&7));
        });
        actor.0.tick_brain(actor.as_ref());
        actor.0.with_brain(actor.as_ref(), |brain| {
            assert_eq!(
                brain
                    .get(types::ATTACK_TARGET)
                    .map(|target| target.get_entity().entity_id),
                Some(redirect_to),
            );
            assert!(brain.get(types::CANT_REACH_WALK_TARGET_SINCE).is_none());
        });
        actor.0.with_brain(actor.as_ref(), |brain| {
            brain.set(types::CANT_REACH_WALK_TARGET_SINCE, 9);
        });
        actor.0.set_target(None);
        actor.0.tick_brain(actor.as_ref());
        actor.0.with_brain(actor.as_ref(), |brain| {
            assert_eq!(
                brain
                    .get(types::ATTACK_TARGET)
                    .map(|target| target.get_entity().entity_id),
                Some(redirect_to),
            );
            assert_eq!(brain.get(types::CANT_REACH_WALK_TARGET_SINCE), Some(&9));
        });
        actor.0.set_target(None);
        actor.0.tick_brain(actor.as_ref());
        actor.0.with_brain(actor.as_ref(), |brain| {
            assert!(brain.get(types::ATTACK_TARGET).is_none());
            assert_eq!(brain.get(types::CANT_REACH_WALK_TARGET_SINCE), Some(&9));
        });
        actor.0.tick_brain(actor.as_ref());
        assert_eq!(listener.calls.load(Ordering::Relaxed), 5);
        actor.0.with_brain(actor.as_ref(), |brain| {
            assert_eq!(brain.get(types::LAST_SLEPT), Some(&123));
            assert!(brain.get(types::ATTACK_TARGET).is_none());
        });
        // Creaking gaze changes its target synchronously, outside the Brain tick.
        let try_change = || {
            assert!(!actor.set_mob_target(Some(proposed.clone()), TargetReason::ClosestEntity));
            actor
                .0
                .stored_target()
                .map(|target| target.get_entity().entity_id)
        };
        assert_eq!(try_change(), Some(redirect_to));
        actor.0.set_target(None);
        assert_eq!(try_change(), None);
        actor.0.set_target(Some(listener.redirect_to.clone()));
        assert_eq!(try_change(), Some(redirect_to));
        actor.0.set_target(None);
        assert_eq!(try_change(), None);
        assert_eq!(listener.calls.load(Ordering::Relaxed), 9);
        server.shutdown().await;
        Ok(())
    }

    fn zombie(world: &Arc<World>, y: f64) -> Arc<ZombieEntity> {
        ZombieEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, y, 0.0),
            &EntityType::ZOMBIE,
        ))
    }

    fn player_at(world: &Arc<World>, x: f64, y: f64) -> Entity {
        Entity::new(world.clone(), Vector3::new(x, y, 0.0), &EntityType::PLAYER)
    }

    fn reaches(world: &Arc<World>, zombie: &ZombieEntity, dx: f64, dy: f64) -> bool {
        let y = zombie.get_entity().pos.load().y + dy;
        zombie.is_in_attack_range(&player_at(world, dx, y))
    }

    #[tokio::test]
    async fn zombie_reach_matches_vanilla() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let zombie = zombie(&world, 64.0);
        // Half widths 0.3 + 0.3 plus the reach: sqrt(2.04) between the centres
        assert!(reaches(&world, &zombie, 1.428, 0.0));
        assert!(!reaches(&world, &zombie, 1.429, 0.0));
        // No vertical reach: only the zombie's own 1.95 height and the player's 1.8
        assert!(reaches(&world, &zombie, 1.0, 1.94));
        assert!(!reaches(&world, &zombie, 1.0, 1.951));
        assert!(reaches(&world, &zombie, 1.0, -1.79));
        assert!(!reaches(&world, &zombie, 1.0, -1.801));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spear_reach_uses_mob_factor_and_min_range() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let zombie = zombie(&world, 64.0);
        zombie
            .get_mob_entity()
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(
                &EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::IRON_SPEAR),
            );
        // Spear 2.0..4.5 at mob factor 0.5: 1.0..2.25 past the 0.6 of half widths
        assert!(!reaches(&world, &zombie, 1.59, 0.0));
        assert!(reaches(&world, &zombie, 1.61, 0.0));
        assert!(reaches(&world, &zombie, 2.84, 0.0));
        assert!(!reaches(&world, &zombie, 2.86, 0.0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn mounted_reach_spans_the_vehicle_width() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let horse: Arc<dyn EntityBase> = Arc::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::HORSE,
        ));
        let zombie = zombie(&world, 64.0);
        horse
            .get_entity()
            .add_passenger(horse.clone(), zombie.clone());
        crate::entity::position_rider(horse.as_ref(), zombie.as_ref());
        // Horse half width 0.6982422 + player 0.3 + reach
        assert!(reaches(&world, &zombie, 1.826, 0.0));
        assert!(!reaches(&world, &zombie, 1.827, 0.0));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn riding_hitbox_clips_below_the_seat() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let pig: Arc<dyn EntityBase> = Arc::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::PIG,
        ));
        let rider: Arc<dyn EntityBase> = Arc::new(player_at(&world, 0.0, 64.0));
        pig.get_entity().add_passenger(pig.clone(), rider.clone());
        crate::entity::position_rider(pig.as_ref(), rider.as_ref());
        let entity = rider.get_entity();
        let hitbox = entity.get_hitbox();
        let bounding_box = entity.bounding_box.load();
        // Pig seat 0.86875 up, the player held 0.6 above its feet
        assert!((hitbox.min.y - 64.868_75).abs() < 1e-6);
        assert!((bounding_box.min.y - 64.268_75).abs() < 1e-6);
        assert_eq!(hitbox.max, bounding_box.max);
        assert_eq!(hitbox.min.x, bounding_box.min.x);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn zombie_hitbox_matches_vanilla_type_size() {
        let size = Entity::type_dimensions(&EntityType::ZOMBIE);
        assert_eq!(size.width, 0.6);
        assert_eq!(size.height, 1.95);
        assert_eq!(size.eye_height, 1.74);
        let scaled = size.scale(2.0);
        assert_eq!(scaled.width, 1.2);
        assert_eq!(scaled.height, 3.9);
        assert_eq!(scaled.eye_height, 3.48);
    }
}

#[cfg(test)]
mod navigation_update_tests {
    use super::*;
    use crate::entity::ai::{
        goal::Goal,
        pathfinder::{node::Node, path::Path},
        test_support::world,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn route(target: i32) -> Path {
        let mut path = Path::new(
            vec![
                Node::new(BlockPos::new(0, 64, 0)),
                Node::new(BlockPos::new(4, 64, 0)),
                Node::new(BlockPos::new(target, 64, 0)),
            ],
            BlockPos::new(target, 64, 0),
            true,
        );
        path.set_next_node_index(1);
        path
    }

    fn mob(world: Arc<World>) -> MobEntity {
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 21;
        let mob = MobEntity::new(Entity::new(
            world,
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::BAT,
        ));
        let mut navigator = mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *navigator = Navigator::flying();
        navigator.move_to_path(Some(route(8)), 1.0, &mob.living_entity);
        drop(navigator);
        mob
    }

    #[tokio::test]
    async fn contended_notifications_survive_and_drain_for_no_ai_mobs() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = mob(world.clone());
        mob.set_no_ai(true);
        let before = {
            let navigator = mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sequence = world
                .navigation_change_sequence
                .fetch_add(1, Ordering::AcqRel)
                + 1;
            mob.on_navigation_block_changed(BlockPos::new(4, 64, 0), world.uuid, sequence);
            navigator.get_path().map(Path::get_next_node_index)
        };
        assert_eq!(before, Some(1));
        mob.process_navigation_updates();
        let index = mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_path()
            .map(Path::get_next_node_index);
        world.level.shutdown().await;
        assert_eq!(index, Some(0));
        assert!(mob.is_no_ai());
        Ok(())
    }

    struct Probe(MobEntity);

    impl Mob for Probe {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.0
        }
    }

    struct ChangeRouteBlock;

    impl Goal for ChangeRouteBlock {
        fn can_start(&mut self, _mob: &dyn Mob) -> bool {
            true
        }

        fn tick(&mut self, mob: &dyn Mob) {
            let mob = mob.get_mob_entity();
            let _navigator = mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let world = mob.living_entity.entity.world.load();
            let sequence = world
                .navigation_change_sequence
                .fetch_add(1, Ordering::AcqRel)
                + 1;
            mob.on_navigation_block_changed(BlockPos::new(4, 64, 0), world.uuid, sequence);
        }
    }

    struct ReadRoute(Arc<std::sync::Mutex<Option<usize>>>);

    impl Goal for ReadRoute {
        fn can_start(&mut self, _mob: &dyn Mob) -> bool {
            true
        }

        fn tick(&mut self, mob: &dyn Mob) {
            *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = mob
                .get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_path()
                .map(Path::get_next_node_index);
        }
    }

    #[tokio::test]
    async fn later_goals_see_routes_recomputed_by_an_earlier_goal() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = Probe(mob(world.clone()));
        let seen = Arc::new(std::sync::Mutex::new(None));
        mob.0.add_goal(0, ChangeRouteBlock);
        mob.0.add_goal(1, ReadRoute(seen.clone()));

        mob.0.server_ai_step(&mob, &mob);
        world.level.shutdown().await;

        assert_eq!(
            *seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some(0)
        );
        Ok(())
    }

    #[tokio::test]
    async fn explicit_routes_supersede_older_notifications_including_equal_routes() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = mob(world.clone());
        for target in [8, 10] {
            let mut navigator = mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let sequence = world
                .navigation_change_sequence
                .fetch_add(1, Ordering::AcqRel)
                + 1;
            mob.on_navigation_block_changed(BlockPos::new(4, 64, 0), world.uuid, sequence);
            navigator.move_to_path(Some(route(target)), 1.0, &mob.living_entity);
            drop(navigator);
            mob.process_navigation_updates();
            let navigator = mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert_eq!(navigator.get_path().map(Path::get_next_node_index), Some(1));
            assert_eq!(
                navigator.get_path().map(Path::get_target),
                Some(BlockPos::new(target, 64, 0))
            );
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn notifications_from_an_old_world_do_not_touch_a_new_world_route() -> TestResult {
        let first_folder = tempfile::tempdir()?;
        let second_folder = tempfile::tempdir()?;
        let first = world(&first_folder);
        let second = world(&second_folder);
        let mob = mob(first.clone());
        second
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age = 21;
        {
            let mut navigator = mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            first.navigation_change_sequence.store(1, Ordering::Release);
            mob.on_navigation_block_changed(BlockPos::new(4, 64, 0), first.uuid, 1);
            mob.living_entity.entity.set_world(second.clone());
            navigator.move_to_path(Some(route(8)), 1.0, &mob.living_entity)
        };
        mob.process_navigation_updates();
        let index = mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_path()
            .map(Path::get_next_node_index);
        first.level.shutdown().await;
        second.level.shutdown().await;
        assert_eq!(index, Some(1));
        Ok(())
    }

    fn activate_chunk(world: &World, chunk: pumpkin_util::math::vector2::Vector2<i32>) {
        *world
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Arc::new(std::iter::once(chunk).collect());
    }

    #[tokio::test]
    async fn send_block_updated_notifies_only_nearby_navigating_mobs() -> TestResult {
        use pumpkin_data::Block;
        use pumpkin_util::math::vector2::Vector2;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        activate_chunk(&world, Vector2::new(0, 0));

        let near = Arc::new(Probe(mob(world.clone())));
        let far = Arc::new(Probe(mob(world.clone())));
        far.0
            .living_entity
            .entity
            .set_pos(Vector3::new(500.5, 64.0, 500.5));
        far.0
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .move_to_path(
                Some({
                    let mut path = Path::new(
                        (0..=8)
                            .map(|x| Node::new(BlockPos::new(500 + x, 64, 500)))
                            .collect(),
                        BlockPos::new(508, 64, 500),
                        true,
                    );
                    path.set_next_node_index(1);
                    path
                }),
                1.0,
                &far.0.living_entity,
            );

        let idle = Arc::new(Probe(mob(world.clone())));
        idle.0
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop();

        assert!(world.add_entity_silent(near.clone()));
        assert!(world.add_entity_silent(far.clone()));
        assert!(world.add_entity_silent(idle.clone()));

        // Hold locks on far and idle mobs so any spurious notification would queue up.
        let near_index = {
            let _far_lock = far
                .0
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _idle_lock = idle
                .0
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            world.send_block_updated(
                &BlockPos::new(4, 64, 0),
                Block::AIR.default_state.id,
                Block::STONE.default_state.id,
            );

            assert!(
                far.0.pending_navigation_updates.is_empty(),
                "far navigating mob should not be notified for distant chunk update"
            );
            assert!(
                idle.0.pending_navigation_updates.is_empty(),
                "idle mob with no active path should not be notified"
            );
            near.0
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_path()
                .map(Path::get_next_node_index)
        };
        assert_eq!(near_index, Some(0));

        near.0
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop();
        world.remove_entity(far.as_ref());
        assert!(world.navigation_index.is_empty());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn distant_block_updates_do_not_falsely_invalidate_cached_or_equivalent_paths()
    -> TestResult {
        use pumpkin_data::Block;
        use pumpkin_util::math::vector2::Vector2;

        let folder = tempfile::tempdir()?;
        let first = world(&folder);
        activate_chunk(&first, Vector2::new(30, 30));

        let actor = Arc::new(Probe(mob(first.clone())));
        assert!(first.add_entity_silent(actor.clone()));

        // Fire distant collision-shape updates far from the mob's route at (0..=8, 64, 0).
        for step in 0..10 {
            first.send_block_updated(
                &BlockPos::new(480 + step, 64, 480),
                Block::AIR.default_state.id,
                Block::STONE.default_state.id,
            );
        }

        // Re-installing an equivalent route must preserve progress and stay registered.
        let preserved_index = {
            let mut navigator = actor
                .0
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(navigator.move_to_path(Some(route(8)), 1.0, &actor.0.living_entity));
            navigator.get_path().map(Path::get_next_node_index)
        };
        assert_eq!(preserved_index, Some(1));
        assert!(!first.navigation_index.is_empty());

        // Switching worlds removes the entity from the old world's navigation index.
        let second_folder = tempfile::tempdir()?;
        let second = world(&second_folder);
        actor.0.living_entity.entity.set_world(second.clone());
        assert!(first.navigation_index.is_empty());

        first.level.shutdown().await;
        second.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::entity::{
        ai::{goal::Goal, test_support::world},
        mob::slime::SlimeEntity,
        passive::cow::CowEntity,
    };

    struct ControlProbe(Controls, Arc<AtomicBool>);

    #[tokio::test]
    async fn audited_reach_covers_entity_collisions_at_an_increased_step_height()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        cow.get_mob_entity().living_entity.update_attribute(
            &Attributes::STEP_HEIGHT,
            |attribute| {
                attribute.base_value = 10.0;
                attribute.mark_dirty();
            },
        );
        let shulker = super::shulker::ShulkerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 74.0, 0.5),
            &EntityType::SHULKER,
        ));
        let reach = cow
            .get_mob_entity()
            .audited_reach(cow.as_ref())
            .ok_or("missing audited reach")?;
        let body = reach
            .bounding_box
            .expand(reach.motion.0, reach.motion.1, reach.motion.0);
        assert!(body.intersects(&shulker.get_entity().bounding_box.load()));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn audited_reach_covers_a_route_after_the_mob_grows_up()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::pathfinder::{node::Node, path::Path};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let mob = cow.get_mob_entity();
        let standing = mob
            .audited_reach(cow.as_ref())
            .ok_or("missing adult reach")?;
        let destination = BlockPos::new(8, 64, 0);
        assert!(
            mob.navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .move_to_path(
                    Some(Path::new(vec![Node::new(destination)], destination, true)),
                    1.25,
                    &mob.living_entity,
                )
        );
        cow.get_entity().age.store(-1, Relaxed);
        let baby = mob
            .audited_reach(cow.as_ref())
            .ok_or("missing baby reach")?;
        cow.get_entity().age.store(0, Relaxed);
        let grown = mob
            .audited_reach(cow.as_ref())
            .ok_or("missing grown reach")?;
        assert!(baby.motion.0 > standing.motion.0);
        assert_eq!(grown.motion, baby.motion);
        cow.get_entity().age.store(-1, Relaxed);
        mob.navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_speed(1.0);
        let slower_route = mob
            .audited_reach(cow.as_ref())
            .ok_or("missing slower route reach")?;
        assert_eq!(slower_route.motion, baby.motion);
        cow.get_entity().age.store(0, Relaxed);
        mob.navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_path_mut()
            .ok_or("missing retained path")?
            .advance();
        let done = mob
            .audited_reach(cow.as_ref())
            .ok_or("missing done reach")?;
        assert_eq!(done.motion, standing.motion);
        world.level.shutdown().await;
        Ok(())
    }

    impl Goal for ControlProbe {
        fn can_start(&mut self, _mob: &dyn Mob) -> bool {
            true
        }
        fn tick(&mut self, _mob: &dyn Mob) {
            self.1.store(true, Relaxed);
        }
        fn controls(&self) -> Controls {
            self.0
        }
    }

    fn run_controlled_goals(mob: &dyn Mob) -> [bool; 3] {
        let entity = mob.get_mob_entity();
        entity.clear_ai_goals(mob);
        let ran: [Arc<AtomicBool>; 3] = std::array::from_fn(|_| Arc::new(AtomicBool::new(false)));
        {
            let goals = &entity.goals_selector;
            for (control, observed) in [Controls::MOVE, Controls::LOOK, Controls::JUMP]
                .into_iter()
                .zip(&ran)
            {
                goals.add_goal(0, Box::new(ControlProbe(control, observed.clone())));
            }
        }
        mob.update_control_flags();
        GoalSelector::tick(&entity.goals_selector, mob);
        ran.map(|ran| ran.load(Relaxed))
    }

    #[tokio::test]
    async fn control_flags_use_the_controlling_passenger_and_boat_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let rider = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        cow.get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(rider.clone());
        assert_eq!(run_controlled_goals(&*cow), [false, false, false]);
        let slime = SlimeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::SLIME,
        ));
        {
            let mut passengers = cow
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            passengers.insert(0, slime);
        };
        assert_eq!(run_controlled_goals(&*cow), [true, true, true]);
        cow.get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::OAK_BOAT,
        )));
        cow.get_entity().set_vehicle(Some(Arc::downgrade(&boat)));
        let boat_controls = run_controlled_goals(&*cow);
        let chest_boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::OAK_CHEST_BOAT,
        )));
        cow.get_entity()
            .set_vehicle(Some(Arc::downgrade(&chest_boat)));
        let chest_boat_controls = run_controlled_goals(&*cow);
        world.level.shutdown().await;
        assert_eq!(boat_controls, [true, true, false]);
        assert_eq!(chest_boat_controls, [true, true, false]);
        Ok(())
    }

    #[tokio::test]
    async fn riders_steer_the_mob_they_control() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let rider = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        cow.get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(rider.clone());
        let cow_base: Arc<dyn EntityBase> = cow.clone();
        rider
            .get_entity()
            .set_vehicle(Some(Arc::downgrade(&cow_base)));
        rider.get_mob_entity().steered().navigator().set_progress(
            crate::entity::ai::pathfinder::NavigatorGoal::new(
                Vector3::new(0.0, 64.0, 0.0),
                Vector3::new(8.0, 64.0, 0.0),
                1.0,
            ),
        );
        let cow_navigating = !cow
            .get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_idle();
        let rider_navigating = !rider
            .get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_idle();
        cow.get_mob_entity().set_no_ai(true);
        let steers_itself = std::ptr::eq(
            rider.get_mob_entity().steered().mob_entity(),
            rider.get_mob_entity(),
        );
        world.level.shutdown().await;
        assert!(cow_navigating);
        assert!(!rider_navigating);
        assert!(steers_itself);
        Ok(())
    }

    #[tokio::test]
    async fn animal_server_ai_step_clears_love_when_age_is_nonzero()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ageable::AgeableMob;
        use crate::entity::passive::armadillo::ArmadilloEntity;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let armadillo = ArmadilloEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMADILLO,
        ));

        armadillo.mob_entity.set_love_ticks(600, None);
        armadillo
            .mob_entity
            .server_ai_step(armadillo.as_ref(), armadillo.as_ref());
        let adult_in_love = armadillo.mob_entity.is_in_love();

        armadillo.set_age(6000);
        armadillo
            .mob_entity
            .server_ai_step(armadillo.as_ref(), armadillo.as_ref());
        let cooldown_in_love = armadillo.mob_entity.is_in_love();

        armadillo.set_baby(true);
        armadillo.mob_entity.set_love_ticks(600, None);
        armadillo
            .mob_entity
            .server_ai_step(armadillo.as_ref(), armadillo.as_ref());
        let baby_in_love = armadillo.mob_entity.is_in_love();

        world.level.shutdown().await;
        assert!(adult_in_love);
        assert!(!cooldown_in_love);
        assert!(!baby_in_love);
        Ok(())
    }
}
