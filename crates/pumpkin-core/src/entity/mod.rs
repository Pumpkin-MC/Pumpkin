use crate::block::blocks::bubble_column;
use crate::block::entities::piston;
use crate::plugin::api::events::entity::entity_teleport::EntityTeleportEvent;
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::{
    entity::{
        ai::brain::memory::codec::{block_pos_from_tag, block_pos_to_tag},
        decoration::leash_knot::LeashKnotEntity,
        item::ItemEntity,
    },
    net::{ClientPlatform, bedrock::BedrockClient, java::JavaClient},
    server::Server,
    world::{
        Explosion, World,
        entity_tracker::{TrackedEntity, UnlinkDispatch, ViewerSession},
        portal::{PortalProcessor, PortalType, TeleportTransition},
    },
};
use arc_swap::ArcSwap;
use bytes::BufMut;
use crossbeam::atomic::AtomicCell;
use living::LivingEntity;
use player::Player;
use projectile_deflection::ProjectileDeflection;
use pumpkin_data::BlockState;
use pumpkin_data::biome::Biome;
use pumpkin_data::block_properties::blocks_movement;
use pumpkin_data::block_state::PistonBehavior;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::{EntityAttachments, EntityStatus};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_data::{
    block_properties::{Facing, HorizontalFacing},
    damage::DamageType,
    entity::{EntityPose, EntityType, MovementEmission},
    game_event::GameEvent,
    sound::{Sound, SoundCategory},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::client::{
    CAddActor, CSetActorLink, CSetActorMotion, common::ActorLink,
};
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::{
    PositionFlag,
    bedrock::client::set_actor_data::{
        CSetActorData, MetadataValue, PropertySyncData, SyncedActorDataList, entity_data_flag,
        entity_data_key,
    },
    codec::var_int::VarInt,
    codec::var_ulong::VarULong,
    java::client::play::{
        CEntityPositionSync, CEntityVelocity, CPlayerPosition, CSetEntityMetadata, CSetPassengers,
        CSpawnEntity, Metadata, MetadataSerializer,
    },
    packet::Packet,
};
use pumpkin_util::math::vector3::Axis;
use pumpkin_util::math::{
    boundingbox::{BoundingBox, EntityDimensions},
    get_section_cord, pack_degrees,
    position::BlockPos,
    vector2::Vector2,
    vector3::Vector3,
    wrap_degrees,
};
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::hover::HoverEvent;
use pumpkin_util::version::JavaMinecraftVersion;
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc, Weak,
    atomic::{
        AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64,
        Ordering::{self, Relaxed},
    },
};
use uuid::Uuid;

pub mod ageable;
pub mod ai;
pub mod area_effect_cloud;
pub mod attributes;
pub mod boss;
pub mod bouncy;
pub mod breath;
pub mod bucketable;
pub mod crackiness;
pub mod custom_sound;
pub mod decoration;
pub mod dismount_helper;
pub mod effect;
pub mod experience_orb;
pub mod falling;
pub mod hunger;
pub mod interaction;
pub mod item;
pub mod item_steerable;
pub mod lightning;
pub mod living;
pub mod marker;
pub mod mob;
pub mod ominous_item_spawner;
pub mod passive;
pub mod player;
pub mod projectile;
pub mod projectile_deflection;
pub mod shearable;
pub mod spawn_util;
pub mod synched_entity_data;
pub mod tnt;
pub mod r#type;
pub mod vehicle;
pub mod velocity_transfer;
pub mod weak_slot;

pub use lightning::LightningBoltEntity;

pub(crate) mod combat;
pub mod predicate;

fn axis_step_order(movement: Vector3<f64>) -> [Axis; 3] {
    if movement.x.abs() < movement.z.abs() {
        [Axis::Y, Axis::Z, Axis::X]
    } else {
        Axis::all()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelayedLeash {
    Entity(Uuid),
    Knot(BlockPos),
}

struct SavedLeashHolder {
    holder: Weak<dyn EntityBase>,
    uuid: Uuid,
}

const LEASH_RESTORE_TIMEOUT: i32 = 100;

/// The maximum number of scoreboard tags an entity can carry, matching Vanilla.
pub const MAX_SCOREBOARD_TAGS: usize = 1024;

/// Vanilla `MoverType`, for the movers that move differently.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MoverType {
    /// Vanilla `SELF`: the entity's own movement.
    SelfMove,
    /// Vanilla `PISTON`: pushed or dragged by a moving block.
    Piston,
    /// Vanilla `SHULKER` and `SHULKER_BOX`: pushed by a shulker or a shulker box lid.
    Shulker,
}

/// How far pistons moved an entity along each axis in one game tick.
#[derive(Clone, Copy, Default)]
struct PistonDeltas {
    game_time: i64,
    amounts: [f64; 3],
}

/// Offset of vanilla `getOnPos()`.
const ON_POS_OFFSET: f32 = 1.0e-5;
/// Offset of vanilla `getOnPosLegacy()`, the block that gets `stepOn`, `fallOn` and bounces.
const ON_POS_LEGACY_OFFSET: f32 = 0.2;
/// Offset of vanilla `getBlockPosBelowThatAffectsMyMovement()`.
const BELOW_AFFECTING_MOVEMENT_OFFSET: f32 = 0.500_001;

pub(crate) const COLLISION_QUERY_MARGIN: f64 = 1.0E-7;

const MAX_LOADED_MOTION: f64 = 10.0;
const MAX_HORIZONTAL_POSITION: f64 = 3.000_051_2E7;
const MAX_VERTICAL_POSITION: f64 = 2.0E7;

/// Fluid current speeds of `updateFluidHeightAndDoFluidPushing`.
const WATER_PUSH_SPEED: f64 = 0.014;
const FAST_LAVA_PUSH_SPEED: f64 = 0.007;
const LAVA_PUSH_SPEED: f64 = FAST_LAVA_PUSH_SPEED / 3.0;

/// Speed range of `moveTowardsClosestSpace`.
const PUSH_OUT_MIN_SPEED: f64 = 0.1;
const PUSH_OUT_RANDOM_SPEED: f64 = 0.2;
pub(crate) const MAX_PUSH_OUT_SPEED: f64 = PUSH_OUT_MIN_SPEED + PUSH_OUT_RANDOM_SPEED;

#[must_use]
pub(crate) const fn lava_push_speed(fast_lava: bool) -> f64 {
    if fast_lava {
        FAST_LAVA_PUSH_SPEED
    } else {
        LAVA_PUSH_SPEED
    }
}

/// Speed water and lava currents can add together in one tick.
#[must_use]
pub(crate) const fn max_fluid_push_speed(fast_lava: bool) -> f64 {
    WATER_PUSH_SPEED + lava_push_speed(fast_lava)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GearDamage {
    Armor,
    Helmet,
}

/// Returns the [`EntityStatus`] that should be broadcast when the given
/// equipment slot breaks.
#[must_use]
pub const fn hand_equipment_slot(hand: pumpkin_util::Hand) -> EquipmentSlot {
    match hand {
        pumpkin_util::Hand::Right => EquipmentSlot::MAIN_HAND,
        pumpkin_util::Hand::Left => EquipmentSlot::OFF_HAND,
    }
}

#[must_use]
pub const fn equipment_break_status(slot: &EquipmentSlot) -> EntityStatus {
    match slot {
        EquipmentSlot::MainHand(_) => EntityStatus::MainhandBreak,
        EquipmentSlot::OffHand(_) => EntityStatus::OffhandBreak,
        EquipmentSlot::Head(_) => EntityStatus::HeadBreak,
        EquipmentSlot::Chest(_) => EntityStatus::ChestBreak,
        EquipmentSlot::Legs(_) => EntityStatus::LegsBreak,
        EquipmentSlot::Feet(_) => EntityStatus::FeetBreak,
        EquipmentSlot::Body(_) => EntityStatus::BodyBreak,
        EquipmentSlot::Saddle(_) => EntityStatus::SaddleBreak,
    }
}

impl dyn EntityBase + '_ {
    pub(crate) fn is_living_or_vehicle(&self) -> bool {
        let kind = self.get_entity().entity_type;
        self.get_living_entity().is_some()
            || kind.boat.is_some()
            || vehicle::minecart::is_minecart(kind)
    }

    pub(crate) fn is_client_authoritative(&self) -> bool {
        self.get_entity().entity_type == &EntityType::PLAYER
            || self
                .get_controlling_passenger()
                .is_some_and(|passenger| passenger.get_player().is_some())
    }

    /// Inherent on the trait object so both sides can be `&dyn EntityBase`.
    #[must_use]
    pub fn is_allied_to(&self, other: &dyn EntityBase) -> bool {
        self.get_entity().entity_id == other.get_entity().entity_id
            || self.considers_entity_as_ally(other)
            || other.considers_entity_as_ally(self)
    }

    /// Vanilla `getPassengerRidingPosition`: where this vehicle seats the passenger.
    #[must_use]
    pub fn passenger_riding_position(&self, passenger: &Entity) -> Option<Vector3<f64>> {
        let (index, rider) = self
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .enumerate()
            .find(|(_, rider)| rider.get_entity().entity_id == passenger.entity_id)
            .map(|(index, rider)| (index, rider.clone()))?;
        let seat = self
            .passenger_attachment_point(rider.as_ref(), index)
            .or_else(|| default_passenger_attachment_point(self, index))?;
        Some(self.get_entity().pos.load() + seat)
    }

    #[must_use]
    pub fn do_teams_allow_damage(&self, other: &dyn EntityBase) -> bool {
        let Some(team) = self.get_team_name() else {
            return true;
        };
        other.get_team_name().as_ref() != Some(&team)
            || self
                .get_team()
                .is_some_and(|team| team.is_allow_friendly_fire())
    }
}

/// `Direction.LEGACY_ID_CODEC` uses boxed `Number.byteValue`, which truncates fractions.
fn read_legacy_direction(nbt: &NbtCompound, key: &str) -> Option<BlockDirection> {
    let id = match nbt.get(key)? {
        NbtTag::Float(value) => *value as i32,
        NbtTag::Double(value) => *value as i32,
        tag => tag.as_numeric_int()?,
    };
    BlockDirection::by_index(usize::from((id as i8).unsigned_abs()))
}

/// Maps Java entity types to Bedrock runtime entity identifiers where the naming differs.
#[must_use]
pub const fn entity_type_to_bedrock_identifier(entity_type: &EntityType) -> &'static str {
    if entity_type.id == EntityType::EXPERIENCE_ORB.id {
        "minecraft:xp_orb"
    } else if entity_type.id == EntityType::FISHING_BOBBER.id {
        "minecraft:fishing_hook"
    } else if entity_type.id == EntityType::EVOKER_FANGS.id {
        "minecraft:evocation_fang"
    } else if entity_type.id == EntityType::TRIDENT.id {
        "minecraft:thrown_trident"
    } else if entity_type.id == EntityType::FIREWORK_ROCKET.id {
        "minecraft:fireworks_rocket"
    } else if entity_type.id == EntityType::EYE_OF_ENDER.id {
        "minecraft:eye_of_ender_signal"
    } else if entity_type.id == EntityType::ZOMBIE_VILLAGER.id {
        "minecraft:zombie_villager_v2"
    } else if entity_type.boat.is_some() {
        if crate::entity::vehicle::boat::is_chest_boat(entity_type) {
            "minecraft:chest_boat"
        } else {
            "minecraft:boat"
        }
    } else {
        entity_type.resource_name
    }
}

/// The default [`EntityBase::push`], for overrides that extend it.
pub(crate) fn push_entity<T: EntityBase + ?Sized>(this: &T, entity: &dyn EntityBase) {
    push_contact(this, entity, |other, push| {
        if other.apply_push_impulse(push) {
            other
                .get_entity()
                .velocity_dirty
                .store(true, Ordering::SeqCst);
        }
    });
}

fn push_contact<T: EntityBase + ?Sized>(
    this: &T,
    entity: &dyn EntityBase,
    push_other: fn(&dyn EntityBase, Vector3<f64>),
) {
    if this.get_mob().is_some_and(|mob| !mob.mob_can_push()) {
        return;
    }
    // Vanilla `LivingEntity.push`: sleeping entities neither push nor get pushed here.
    if this.get_living_entity().is_some() && this.get_entity().pose.load() == EntityPose::Sleeping {
        return;
    }

    let self_entity = this.get_entity();
    let other_entity = entity.get_entity();

    if self_entity.no_physics.load(Ordering::Relaxed)
        || other_entity.no_physics.load(Ordering::Relaxed)
        || !this.can_push_contact(entity)
    {
        return;
    }

    if this.is_passenger_of_same_vehicle(entity) {
        return;
    }

    let Some(push) = velocity_transfer::entity_push(
        &velocity_transfer::Motion::of(self_entity),
        &velocity_transfer::Motion::of(other_entity),
    ) else {
        return;
    };

    if !self_entity.has_passengers() && this.is_pushable() {
        this.push_by(push * -1.0);
    }

    // A Java client runs only the other side's `pushEntities` on its player, so
    // the pusher's own half stays off the Bedrock impulse.
    if !other_entity.has_passengers() && entity.is_pushable() {
        push_other(entity, push);
    }
}

fn write_entity_data(entity: &(impl EntityBase + ?Sized), nbt: &mut NbtCompound) {
    entity.get_entity().write_nbt(nbt);
    if let Some(living) = entity.get_living_entity() {
        living.write_living_nbt(nbt);
    }
    if let Some(owner) = entity.get_projectile_owner() {
        owner.write_nbt(nbt);
    }
    entity.write_custom_nbt(nbt);
}

pub(crate) fn chested_mount(
    entity: &dyn EntityBase,
) -> Option<&dyn passive::abstract_horse::AbstractHorse> {
    entity
        .get_mob()?
        .as_abstract_horse()
        .filter(|horse| horse.can_carry_chest())
}

/// Include unoccupied slots too. Equipment can be added after serialization.
pub(crate) fn carries_mount_equipment(entity: &dyn EntityBase) -> bool {
    let kind = entity.get_entity().entity_type;
    kind.has_tag(&tag::EntityType::MINECRAFT_CAN_EQUIP_SADDLE)
        || kind.has_tag(&tag::EntityType::MINECRAFT_CAN_EQUIP_HARNESS)
        || chested_mount(entity).is_some()
}

pub(crate) enum CargoHandoff<'a> {
    Equipment(std::sync::MutexGuard<'a, pumpkin_inventory::entity_equipment::EntityEquipment>),
    Vehicle(vehicle::minecart::container::CargoHandoff<'a>),
    Mount(std::sync::MutexGuard<'a, Arc<pumpkin_inventory::inventory::SimpleInventory>>),
}

type MountCheckpoint<'a, 's> = (
    std::sync::MutexGuard<'a, Arc<pumpkin_inventory::inventory::SimpleInventory>>,
    &'s NbtCompound,
);

fn carries_transfer_cargo(entity: &dyn EntityBase) -> bool {
    entity.has_container_inventory() || chested_mount(entity).is_some()
}

fn close_mount_menus(world: &World, horse: &dyn passive::abstract_horse::AbstractHorse) {
    let inventory: Arc<dyn pumpkin_inventory::Inventory> = horse.inventory();
    if Arc::strong_count(&inventory) > 2 {
        for player in world.players.load().iter() {
            player.close_mount_for_transfer(&inventory);
        }
    }
}

fn passenger_cargo_ready(entity: &dyn EntityBase) -> bool {
    let mut saved = NbtCompound::new();
    write_entity_data(entity, &mut saved);
    chested_mount(entity).map_or_else(
        || {
            vehicle_inventory(entity)
                .is_some_and(|inventory| inventory.lock_matching_cargo(&saved).is_some())
        },
        |horse| {
            lock_saved_equipment(entity, &saved, true).is_some()
                && (!horse.has_chest() || saved.get_list("Items").is_some())
                && horse.horse_data().lock_saved_cargo(&saved).is_some()
        },
    )
}

fn vehicle_inventory(
    entity: &dyn EntityBase,
) -> Option<&Arc<vehicle::minecart::container::MinecartInventory>> {
    let entity = entity.cast_any();
    if let Some(boat) = entity.downcast_ref::<vehicle::boat::AbstractBoat>() {
        boat.container()
    } else {
        entity
            .downcast_ref::<vehicle::minecart::AbstractMinecart>()?
            .container()
    }
}

fn lock_saved_equipment<'a>(
    entity: &'a dyn EntityBase,
    saved: &NbtCompound,
    exclusive: bool,
) -> Option<CargoHandoff<'a>> {
    let living = entity.get_living_entity()?;
    let equipment = living.entity_equipment.try_lock().ok()?;
    // A mount screen may be between reading an item and writing its remainder.
    if exclusive && Arc::strong_count(&living.entity_equipment) != 1 {
        return None;
    }
    let saved_slots = saved.get_compound("equipment");
    for slot in [EquipmentSlot::SADDLE, EquipmentSlot::BODY] {
        let current = match equipment.equipment.get(&slot) {
            Some(stack) if !stack.is_empty() => Some(stack.to_nbt()?),
            _ => None,
        };
        let recorded = saved_slots.and_then(|slots| slots.get_compound(slot.to_name()));
        if current.as_ref() != recorded {
            return None;
        }
    }
    Some(CargoHandoff::Equipment(equipment))
}

impl CargoHandoff<'_> {
    pub(crate) fn retire(self) {
        match self {
            Self::Vehicle(cargo) => cargo.retire(),
            Self::Equipment(mut equipment) => {
                equipment.equipment.remove(&EquipmentSlot::SADDLE);
                equipment.equipment.remove(&EquipmentSlot::BODY);
            }
            Self::Mount(mut inventory) => {
                *inventory = Arc::new(pumpkin_inventory::inventory::SimpleInventory::new(0));
            }
        }
    }
}

/// Capture membership while riding commits are excluded. Entity-specific
/// serializers may acquire unrelated locks, so invoke them only afterwards.
pub(crate) struct PassengerTree {
    pub(crate) entity: Arc<dyn EntityBase>,
    children: Vec<Self>,
}

impl PassengerTree {
    pub(crate) fn capture(entity: Arc<dyn EntityBase>) -> Self {
        let children = entity
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .into_iter()
            .filter(|child| child.get_player().is_none() && !child.get_entity().is_removed())
            .map(Self::capture)
            .collect();
        Self { entity, children }
    }

    pub(crate) fn visit_entities(&self, visit: &mut impl FnMut(&Arc<dyn EntityBase>)) {
        visit(&self.entity);
        for child in &self.children {
            child.visit_entities(visit);
        }
    }

    pub(crate) fn visit_uuids(&self, visit: &mut impl FnMut(uuid::Uuid)) {
        self.visit_entities(&mut |entity| visit(entity.get_entity().entity_uuid));
    }

    pub(crate) fn track_vehicle(&self, storage: &crate::data::player_server::ServerPlayerData) {
        storage.track_departing_node(self.entity.get_entity());
        for child in &self.children {
            child.track_vehicle(storage);
        }
    }

    pub(crate) fn serialize(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        write_entity_data(self.entity.as_ref(), &mut nbt);
        if !self.children.is_empty() {
            nbt.put_list(
                "Passengers",
                self.children
                    .iter()
                    .map(|child| NbtTag::Compound(child.serialize()))
                    .collect(),
            );
        }
        nbt
    }

    // Check topology and whether cargo serialization completed. Retirement
    // also compares the contents against the locked inventory in lock_cargo.
    pub(crate) fn matches(&self, nbt: &NbtCompound) -> bool {
        let children = nbt.get_list("Passengers").unwrap_or_default();
        nbt.get_uuid("UUID") == Some(self.entity.get_entity().entity_uuid)
            && (!self.entity.has_container_inventory()
                || nbt.get_list("Items").is_some()
                || nbt.get_string("LootTable").is_some())
            && chested_mount(self.entity.as_ref()).is_none_or(|horse| {
                nbt.get_bool("ChestedHorse") == Some(horse.has_chest())
                    && (!horse.has_chest() || nbt.get_list("Items").is_some())
            })
            && children.len() == self.children.len()
            && self.children.iter().zip(children).all(|(child, tag)| {
                tag.extract_compound()
                    .is_some_and(|data| child.matches(data))
            })
    }

    /// Recheck the exact graph whose cargo we locked. The caller excludes
    /// riding commits, so a second traversal of the live tree is unnecessary.
    pub(super) fn collect_attached_instances(&self, nodes: &mut Vec<Arc<dyn EntityBase>>) -> bool {
        let passengers = self
            .entity
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A removed rider may still be awaiting unlink. A live player, however,
        // must keep the graph in the world even though players have separate saves.
        let mut attached = passengers
            .iter()
            .filter(|rider| !rider.get_entity().is_removed());
        for child in &self.children {
            if !attached
                .next()
                .is_some_and(|rider| Arc::ptr_eq(&child.entity, rider))
            {
                return false;
            }
        }
        if attached.next().is_some() {
            return false;
        }
        drop(passengers);
        nodes.push(self.entity.clone());
        self.children
            .iter()
            .all(|child| child.collect_attached_instances(nodes))
    }

    pub(crate) fn lock_cargo<'a>(
        &'a self,
        saved: &NbtCompound,
        locked: &mut Vec<CargoHandoff<'a>>,
    ) -> Option<()> {
        self.lock_tree_cargo(saved, locked, None)
    }

    // Existing menus can retain handles during a world checkpoint. Lock
    // both the inventory owners and their slots while comparing the player.
    pub(crate) fn with_checkpoint<T>(
        trees: &[(Self, NbtCompound)],
        publish: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let mut cargo = Vec::new();
        let mut mounts = Vec::new();
        for (tree, saved) in trees {
            tree.lock_tree_cargo(saved, &mut cargo, Some(&mut mounts))?;
        }
        let mut slots = Vec::with_capacity(mounts.len());
        for (inventory, saved) in &mounts {
            let Ok(items) = inventory.stacks.try_read() else {
                return None;
            };
            if saved.get_bool("ChestedHorse") == Some(true) {
                let mut live = NbtCompound::new();
                live.put_list("Items", Vec::new());
                pumpkin_inventory::inventory::sync_write_items_to_nbt(&items, &mut live);
                if live.get("Items") != saved.get("Items") {
                    return None;
                }
            }
            slots.push(items);
        }
        let result = publish();
        drop(slots);
        result
    }

    fn lock_tree_cargo<'a, 's>(
        &'a self,
        saved: &'s NbtCompound,
        locked: &mut Vec<CargoHandoff<'a>>,
        mut mounts: Option<&mut Vec<MountCheckpoint<'a, 's>>>,
    ) -> Option<()> {
        if carries_mount_equipment(self.entity.as_ref()) {
            locked.push(lock_saved_equipment(
                self.entity.as_ref(),
                saved,
                mounts.is_none(),
            )?);
        }
        if self.entity.has_container_inventory() {
            let inventory = vehicle_inventory(self.entity.as_ref())?;
            locked.push(CargoHandoff::Vehicle(if mounts.is_some() {
                inventory.lock_matching_cargo(saved)?
            } else {
                inventory.lock_saved_cargo(saved)?
            }));
        } else if let Some(horse) = chested_mount(self.entity.as_ref()) {
            if let Some(shared) = &mut mounts {
                shared.push((horse.horse_data().lock_checkpoint_inventory(saved)?, saved));
            } else {
                locked.push(CargoHandoff::Mount(
                    horse.horse_data().lock_saved_cargo(saved)?,
                ));
            }
        }
        let children = saved.get_list("Passengers").unwrap_or_default();
        for (child, data) in self.children.iter().zip(children) {
            child.lock_tree_cargo(data.extract_compound()?, locked, mounts.as_deref_mut())?;
        }
        Some(())
    }
    pub(crate) fn saved_by_player(&self) -> bool {
        let root = self.entity.get_entity();
        root.has_passengers()
            && matches!(root.player_passengers().as_slice(),
            [(rider, _)] if rider.get_player().is_some_and(|player| player.owns_saved_tree(self)))
    }
}

pub trait EntityBase: Send + Sync + std::any::Any {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        write_entity_data(self, nbt);
        self.get_entity().write_passengers(nbt);
    }

    fn write_custom_nbt(&self, _nbt: &mut NbtCompound) {}

    fn get_max_air_supply(&self) -> i32 {
        self.get_mob()
            .map_or(breath::MAX_AIR, mob::Mob::mob_max_air_supply)
    }

    fn increase_air_supply(&self, current: i32) -> i32 {
        self.get_mob().map_or_else(
            || {
                current
                    .wrapping_add(breath::AIR_RECOVERY_RATE)
                    .min(self.get_max_air_supply())
            },
            |mob| mob.mob_increase_air_supply(current),
        )
    }

    fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        self.get_entity()
            .read_nbt_with_max_air_supply(nbt, self.get_max_air_supply());
        if let Some(cube) = self.get_mob().and_then(mob::Mob::as_cube_mob) {
            mob::cube_mob::read_cube_mob_size(cube, nbt);
        }
        if let Some(living) = self.get_living_entity() {
            living.read_living_nbt_non_mut(nbt);
        }
        if let Some(owner) = self.get_projectile_owner() {
            owner.read_nbt(nbt);
        }
        self.read_custom_nbt(nbt);
    }

    fn read_custom_nbt(&self, _nbt: &NbtCompound) {}

    /// Explicit removal of top-level keys, since a missing key on read keeps the field.
    fn remove_nbt(&self, removed: &[Box<str>]) {
        if let Some(owner) = self.get_projectile_owner() {
            owner.remove_nbt(removed);
        }
        self.remove_custom_nbt(removed);
    }

    fn remove_custom_nbt(&self, _removed: &[Box<str>]) {}
    /// Called every tick for this entity.
    ///
    /// The `caller` parameter is a reference to the entity that initiated the tick.
    /// This can be the same entity the method is being called on (`self`),
    /// but in some scenarios (e.g., interactions or events), it might be a different entity.
    ///
    /// The `server` parameter provides access to the game server instance.
    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        if let Some(living) = self.get_living_entity() {
            living.tick(caller, server);
        } else {
            self.get_entity().tick(caller, server);
        }
    }

    #[must_use]
    fn resolve_dynamic_raw_id(
        &self,
        registry: &str,
        name: &str,
        static_fallback: impl FnOnce(&str) -> Option<u32>,
    ) -> Option<u32>
    where
        Self: Sized,
    {
        self.get_entity()
            .resolve_dynamic_raw_id(registry, name, static_fallback)
    }

    #[must_use]
    fn resolve_dynamic_entry_id(
        &self,
        registry: &str,
        raw_id: u32,
        static_fallback: impl FnOnce(u32) -> String,
    ) -> String
    where
        Self: Sized,
    {
        self.get_entity()
            .resolve_dynamic_entry_id(registry, raw_id, static_fallback)
    }

    fn as_any(&self) -> &dyn std::any::Any
    where
        Self: Sized,
    {
        self
    }

    fn get_item_steerable(&self) -> Option<&dyn crate::entity::item_steerable::ItemSteerable> {
        None
    }

    /// Who shot or threw this, for projectiles.
    fn get_projectile_owner(&self) -> Option<&projectile::owner::ProjectileOwner> {
        None
    }

    /// Vanilla `Projectile.getOwner`.
    fn get_owner_entity(&self) -> Option<Arc<dyn EntityBase>> {
        self.get_projectile_owner()?
            .get(&self.get_entity().world.load())
    }

    /// Returns the entity-specific data sent when a Java client starts tracking it.
    fn java_spawn_data(&self) -> VarInt {
        self.get_entity().spawn_data()
    }

    fn get_eye_pos(&self) -> Vector3<f64> {
        self.get_entity().get_eye_pos()
    }

    fn get_looking_vector(&self) -> Vector3<f64> {
        let entity = self.get_entity();
        Vector3::from_yaw_pitch(entity.yaw.load(), entity.pitch.load())
    }

    fn get_component(
        &self,
        _component: pumpkin_data::data_component::DataComponent,
    ) -> Option<Box<dyn pumpkin_data::data_component_impl::DataComponentImpl>> {
        None
    }

    fn init_data_tracker(&self) {
        let entity = self.get_entity();

        // If the internal age is negative, it's a baby
        let is_baby = entity.age.load(Ordering::Relaxed) < 0;

        if is_baby {
            let mut bedrock_meta = SyncedActorDataList::new();
            bedrock_meta.set_flag(entity_data_key::FLAGS, entity_data_flag::BABY as u8, true);
            entity.set_synced_data(tracked_data::ageable_mob::DATA_BABY_ID, true);
            entity.send_bedrock_actor_data(&bedrock_meta);
        }
    }
    fn set_variant_name(&self, _name: &str) {}
    fn apply_implicit_component(
        &self,
        _component: pumpkin_data::data_component::DataComponent,
        _value: &str,
    ) {
    }
    fn set_sound_variant_name(&self, _name: &str) {}

    fn teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
    ) {
        self.teleport_with_cause(position, yaw, pitch, world, TeleportCause::Unknown);
    }

    /// Teleports the entity. Plugins can move or cancel it through
    /// `EntityTeleportEvent`. A player gets `PlayerTeleportEvent` with the cause.
    /// Returns the position the entity was moved to, or `None` if a plugin
    /// cancelled it. A player changing world only starts the move, so the
    /// position is the requested one and a later world-change event may still
    /// alter or cancel it.
    fn teleport_with_cause(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: Arc<World>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        let (position, moved) =
            self.get_entity()
                .teleport_adjusted(position, yaw, pitch, &world, cause, |target| {
                    self.teleport_position(target)
                })?;
        self.on_teleported(&world, moved);
        Some(position)
    }

    fn teleport_position(&self, position: Vector3<f64>) -> Vector3<f64> {
        position
    }

    /// Apply entity-specific effects once the approved move has committed.
    fn on_teleported(&self, _world: &World, _moved: Teleported) {}

    /// Vanilla `Entity.trackingPosition`: the position sent to clients in the spawn
    /// packet, position syncs and movement deltas. A hanging entity sends its block,
    /// from which the client places it.
    fn tracking_position(&self) -> Vector3<f64> {
        self.get_entity().pos.load()
    }

    /// Vanilla `Entity.canUsePortal(false)`: whether this entity may enter a portal.
    fn can_use_portal(&self) -> bool {
        let entity = self.get_entity();
        if entity.is_removed() || entity.has_vehicle() {
            return false;
        }
        // Vanilla takes a player out of the level while the credits roll.
        if self
            .get_player()
            .is_some_and(|player| player.won_game.load(Ordering::Relaxed))
        {
            return false;
        }
        self.get_living_entity()
            .is_none_or(|living| living.is_alive() && entity.pose.load() != EntityPose::Sleeping)
    }

    fn is_pushed_by_fluids(&self) -> bool {
        true
    }

    /// Whether this explosion skips both damage and knockback for the entity.
    fn ignore_explosion(&self, _explosion: &Explosion<'_>, _world: &World) -> bool {
        false
    }

    /// Prevents stale motion from being shown after a chunk's saved entity becomes live.
    fn clear_motion_on_chunk_load(&self) {
        self.get_entity().velocity.store(Vector3::default());
    }

    fn get_gravity(&self) -> f64 {
        0.0
    }

    /// Vanilla `getAirDrag` for non-living entities; living entities use
    /// `LivingEntity::get_air_drag`.
    fn get_air_drag(&self) -> f64 {
        f64::from(0.98f32)
    }

    /// Vanilla `isSuppressingBounce`.
    fn is_suppressing_bounce(&self) -> bool {
        self.get_entity().is_sneaking()
    }

    /// Vanilla `getPistonPushReaction`: `Normal` is vanilla `PUSH_PULL`, `Ignore` is
    /// `IGNORE_ENTITY`.
    fn piston_push_reaction(&self) -> PistonBehavior {
        PistonBehavior::Normal
    }

    /// Extra metadata to accompany this entity when spawned for Bedrock clients (e.g. falling block variant, TNT fuse).
    fn entity_bedrock_spawn_metadata(&self) -> Option<SyncedActorDataList> {
        None
    }

    /// Bedrock network Y above the feet. Endstone `getBaseOffset`.
    fn bedrock_y_offset(&self) -> f64 {
        0.0
    }

    fn bedrock_pos(&self) -> Vector3<f64> {
        self.get_entity()
            .pos
            .load()
            .add_raw(0.0, self.bedrock_y_offset(), 0.0)
    }

    /// Feet position of a Bedrock network position
    fn feet_from_bedrock_pos(&self, bedrock_pos: Vector3<f64>) -> Vector3<f64> {
        bedrock_pos.add_raw(0.0, -self.bedrock_y_offset(), 0.0)
    }

    /// What this entity can touch next tick; `None` means a conservative reach.
    fn audited_reach(&self) -> Option<crate::world::entity_islands::AuditedReach> {
        self.get_mob()
            .and_then(|mob| mob.get_mob_entity().audited_reach(mob))
    }

    fn get_mob(&self) -> Option<&dyn mob::Mob> {
        None
    }

    fn has_container_inventory(&self) -> bool {
        false
    }

    fn get_container_inventory(&self) -> Option<Arc<dyn pumpkin_inventory::Inventory>> {
        None
    }

    /// Players are tracked by profile name, every other entity by its UUID.
    fn get_scoreboard_name(&self) -> String {
        self.get_player().map_or_else(
            || self.get_entity().entity_uuid.to_string(),
            |player| player.gameprofile.name.clone(),
        )
    }

    fn get_team(&self) -> Option<crate::world::scoreboard::Team> {
        if let Some(player) = self.get_player() {
            return player.get_team();
        }
        self.get_shared_team()
    }

    /// The team on the server's scoreboard, ignoring any scoreboard a plugin gave the player.
    fn get_shared_team(&self) -> Option<crate::world::scoreboard::Team> {
        let world = self.get_entity().world.load();
        let scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if scoreboard.get_teams().is_empty() {
            return None;
        }
        scoreboard
            .get_entity_team(&self.get_scoreboard_name())
            .cloned()
    }

    /// The team name alone, which is all the ally checks need. Worth having because
    /// they run once per candidate of every target search, and a `Team` is expensive
    /// to clone.
    fn get_team_name(&self) -> Option<String> {
        if let Some(player) = self.get_player() {
            return player.get_team_name();
        }
        self.get_shared_team_name()
    }

    fn get_shared_team_name(&self) -> Option<String> {
        let world = self.get_entity().world.load();
        let scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if scoreboard.get_teams().is_empty() {
            return None;
        }
        scoreboard
            .get_entity_team(&self.get_scoreboard_name())
            .map(|team| team.name.clone())
    }

    fn considers_entity_as_ally(&self, other: &dyn EntityBase) -> bool {
        if let Some(considered) = self
            .get_mob()
            .and_then(|mob| mob.mob_considers_entity_as_ally(other, None))
        {
            return considered;
        }
        if let Some(tamable) = self.get_mob().and_then(mob::Mob::as_tamable)
            && let Some(considered) = tamable.tamable_considers_entity_as_ally(other)
        {
            return considered;
        }
        self.is_on_same_team(other)
    }

    fn is_on_same_team(&self, other: &dyn EntityBase) -> bool {
        let Some(team) = self.get_team_name() else {
            return false;
        };
        other.get_team_name().is_some_and(|other| other == team)
    }

    fn tick_in_void(&self, _dyn_self: &dyn EntityBase) {
        self.get_entity().remove();
    }

    /// `source` is the entity that dealt the hit, `cause` the attacker behind it.
    fn is_invulnerable_to(
        &self,
        damage_type: &DamageType,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.get_entity().is_invulnerable_to(damage_type, cause)
    }

    /// Returns if damage was successful or not
    fn damage(&self, caller: &dyn EntityBase, amount: f32, damage_type: DamageType) -> bool {
        caller.damage_with_context(caller, amount, damage_type, None, None, None)
    }

    fn on_lightning_strike(
        &self,
        caller: &dyn EntityBase,
        lightning: &lightning::LightningBoltEntity,
    ) {
        // Vanilla `Entity.thunderHit` hits entities with 5 damage and sets them on fire for 8 seconds.
        self.set_on_fire_for(8.0);
        let cause = lightning.get_cause();
        self.damage_with_context(
            caller,
            5.0,
            DamageType::LIGHTNING_BOLT,
            None,
            Some(lightning),
            cause.as_deref().map(|p| p as &dyn EntityBase),
        );
    }

    /// Leashed by four points when the holder supports it (horses, sniffers).
    fn support_quad_leash(&self) -> bool {
        false
    }

    /// Holds a leash by four points (ghasts).
    fn support_quad_leash_as_holder(&self) -> bool {
        false
    }

    /// Notifies this leash holder that an entity leashed to it experienced an elastic interaction.
    fn notify_leash_holder(&self, _leashed: &dyn EntityBase) {}

    /// Checks whether this entity can accept the given passenger.
    fn can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        self.get_entity()
            .has_open_seat(passenger, self.max_passengers())
    }

    /// Maximum number of passengers this entity can carry.
    fn max_passengers(&self) -> usize {
        1
    }

    /// Whether this entity is a flying vehicle exempt from floating-vehicle kicks.
    fn is_flying_vehicle(&self) -> bool {
        false
    }

    /// Called after a passenger has been added to this entity.
    fn on_passenger_added(&self, _passenger: &dyn EntityBase, _is_first_passenger: bool) {}

    /// Called after a passenger has been removed from this entity.
    fn on_passenger_removed(&self, _passenger: &dyn EntityBase, _is_last_passenger: bool) {}

    fn leash_snap_distance(&self) -> f64 {
        Entity::LEASH_SNAP_DISTANCE
    }

    fn leash_elastic_distance(&self) -> f64 {
        Entity::LEASH_ELASTIC_DISTANCE
    }
    fn is_spectator(&self) -> bool {
        false
    }

    /// Called on the old holder after an entity leashed to it was unleashed.
    fn notify_leashee_removed(&self) {}

    /// Vanilla `Entity.canInteractWithLevel`, using `LivingEntity.isAlive` for living entities.
    fn can_interact_with_level(&self) -> bool {
        self.get_living_entity()
            .map_or_else(|| self.get_entity().is_alive(), LivingEntity::is_alive)
            && !self.is_spectator()
    }

    fn can_be_seen_by_anyone(&self) -> bool {
        self.get_living_entity()
            .is_some_and(|living| !self.is_spectator() && living.is_alive())
    }

    fn is_visible_and_vulnerable(&self) -> bool {
        self.get_living_entity()
            .is_some_and(|living| !living.entity.invulnerable.load(Ordering::Relaxed))
            && self.can_be_seen_by_anyone()
    }

    fn can_be_seen_as_enemy(&self) -> bool {
        self.is_visible_and_vulnerable()
    }

    fn is_stepping_carefully(&self) -> bool {
        self.get_entity().is_sneaking()
    }

    fn dampens_vibrations(&self) -> bool {
        false
    }

    fn is_collidable(&self, _entity: Option<&dyn EntityBase>) -> bool {
        false
    }

    fn get_pick_result(&self) -> Option<ItemStack> {
        use pumpkin_data::entity::{entity_from_egg, spawn_egg_ids};
        use pumpkin_data::item::Item;

        let kind = self.get_entity().entity_type;
        spawn_egg_ids()
            .iter()
            .copied()
            .find(|&id| entity_from_egg(id) == Some(kind))
            .and_then(Item::from_id)
            .map(|item| ItemStack::new(1, item))
    }

    fn can_hit(&self) -> bool {
        false
    }

    /// Called while the entity is at the top of a bubble column. Projectiles get the uncapped push.
    fn on_above_bubble_column(&self, drag_down: bool, pos: &BlockPos) {
        let entity = self.get_entity();
        if self.get_projectile_owner().is_some() {
            bubble_column::push_projectile(entity, drag_down, true);
        } else {
            bubble_column::push_entity(entity, drag_down, true);
        }
        bubble_column::send_bubble_column_particles(&entity.world.load(), pos);
    }

    /// Called while the entity is inside a bubble column, below its top.
    fn on_inside_bubble_column(&self, drag_down: bool) {
        let entity = self.get_entity();
        if self.get_projectile_owner().is_some() {
            bubble_column::push_projectile(entity, drag_down, false);
        } else {
            bubble_column::push_entity(entity, drag_down, false);
        }
    }

    /// Whether a projectile bounces back off the world border instead of hitting it, like arrows and bobbers.
    fn should_bounce_on_world_border(&self) -> bool {
        false
    }

    /// Lets the exploding entity change how much a block resists its explosion.
    fn get_block_explosion_resistance(&self, _block: &Block, resistance: f32) -> f32 {
        resistance
    }

    fn can_be_hit_by_projectile(&self) -> bool {
        self.get_entity().is_alive() && self.can_hit()
    }

    /// What a projectile hitting this entity does instead of hitting it.
    fn deflection(&self, _projectile: &dyn EntityBase) -> ProjectileDeflection {
        projectile_deflection::default_deflection(self.get_entity())
    }

    fn on_redirect_projectile(&self, projectile: &dyn EntityBase) {
        let Some(owner) = self.get_projectile_owner() else {
            return;
        };
        let world = self.get_entity().world.load();
        let shooter = owner.get(&world);
        projectile_deflection::deflect(
            projectile,
            ProjectileDeflection::AimDeflect,
            shooter.as_deref(),
            owner.uuid(),
            true,
            Vector3::new(1.0, 1.0, 1.0),
        );
    }

    /// Whether a projectile that hit this entity bounces off or stops, `was_hurt` telling if the
    /// hit did damage. Endermen let missed projectiles fly on.
    fn projectile_receives_side_effects_on_hit(&self, _was_hurt: bool) -> bool {
        true
    }

    /// Whether this projectile accepts a deflection right now.
    fn can_be_deflected(&self) -> bool {
        true
    }

    /// Runs after this projectile was deflected, `by_attack` when a player hit it.
    fn on_deflection(&self, _by_attack: bool) {}

    /// Returns the acceleration sent with Java motion updates for hurting projectiles.
    fn projectile_acceleration_power(&self) -> Option<f64> {
        None
    }

    /// The horizontal direction a living entity hit by this projectile is pushed away from.
    /// `None` for anything that isn't a projectile.
    fn hurt_knockback_direction(&self, _hurt: &Entity) -> Option<(f64, f64)> {
        self.get_projectile_owner().map(|_| {
            let velocity = self.get_entity().velocity.load();
            (velocity.x, velocity.z)
        })
    }

    fn is_immobile(&self) -> bool {
        self.get_living_entity()
            .is_some_and(LivingEntity::is_dead_or_dying)
    }

    fn is_effective_ai(&self) -> bool {
        self.get_mob()
            .is_none_or(|mob| !mob.get_mob_entity().is_no_ai())
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        None
    }

    /// The seat of `passenger` relative to this entity, when the extracted attachment points
    /// don't describe it.
    fn passenger_attachment_point(
        &self,
        _passenger: &dyn EntityBase,
        _index: usize,
    ) -> Option<Vector3<f64>> {
        None
    }

    fn vehicle_attachment_point(&self, _vehicle: &dyn EntityBase) -> Option<Vector3<f64>> {
        None
    }

    fn on_rider_positioned(&self, _passenger: &dyn EntityBase) {}

    fn hurt_gear_slots(&self, _gear: GearDamage) -> &'static [EquipmentSlot] {
        &[]
    }

    fn can_control_vehicle(&self) -> bool {
        !self
            .get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_NON_CONTROLLING_RIDER)
    }

    fn is_flutterer(&self) -> bool {
        false
    }

    fn set_sprinting(&self, is_sprinting: bool) {
        if let Some(living) = self.get_living_entity() {
            living.set_sprinting(is_sprinting);
        } else {
            self.get_entity().set_sprinting(is_sprinting);
        }
    }

    fn get_block_speed_factor(&self) -> f32 {
        self.get_living_entity().map_or_else(
            || self.get_entity().get_block_speed_factor(),
            LivingEntity::get_block_speed_factor,
        )
    }

    /// Vanilla `getSoundSource`.
    fn sound_source(&self) -> SoundCategory {
        self.get_entity().entity_type.sound_source
    }

    /// Vanilla `Entity.playSound`: at the entity, in its sound source, unless it is silent.
    fn play_entity_sound(&self, sound: Sound, volume: f32, pitch: f32) {
        let entity = self.get_entity();
        if !entity.is_silent() {
            entity.world.load().play_sound_fine(
                sound,
                self.sound_source(),
                &entity.pos.load(),
                volume,
                pitch,
            );
        }
    }

    /// Vanilla `getMovementEmission`.
    fn movement_emission(&self) -> MovementEmission {
        self.get_entity().entity_type.movement_emission
    }

    /// Vanilla `nextStep`: the `move_dist` at which the next step sound and event happen.
    fn next_step(&self) -> f32 {
        self.get_entity().default_next_step()
    }

    /// Vanilla `playStepSound`.
    fn play_step_sound(&self, _pos: &BlockPos, state: &BlockState) {
        self.play_block_step_sound(state);
    }

    /// The base `Entity.playStepSound`: the step sound of the block walked on.
    fn play_block_step_sound(&self, state: &BlockState) {
        let sound_type = state.get_sound_type();
        if let Some(step_sound) = sound_type.step_sound {
            self.play_entity_sound(step_sound, sound_type.volume * 0.15, sound_type.pitch);
        }
    }

    /// Vanilla `getSwimSound`.
    fn get_swim_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.swim_sound
    }

    /// Vanilla `playSwimSound`.
    fn play_swim_sound(&self, volume: f32) {
        self.play_default_swim_sound(volume);
    }

    /// The base `Entity.playSwimSound`.
    fn play_default_swim_sound(&self, volume: f32) {
        if let Some(sound) = self.get_swim_sound() {
            let pitch = (rand::random::<f32>() - rand::random::<f32>()).mul_add(0.4, 1.0);
            self.play_entity_sound(sound, volume, pitch);
        }
    }

    /// Vanilla `getSwimSplashSound`.
    fn get_swim_splash_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.swim_splash_sound
    }

    /// Vanilla `getSwimHighSpeedSplashSound`.
    fn get_swim_high_speed_splash_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.swim_high_speed_splash_sound
    }

    /// Vanilla `doWaterSplashEffect`, run when the entity enters water.
    fn do_water_splash_effect(&self, caller: &dyn EntityBase) {
        self.get_entity().water_splash_effect(caller);
    }

    /// Vanilla `LivingEntity.getFallSounds`: the small and big fall damage sounds.
    fn get_fall_sounds(&self) -> (Sound, Sound) {
        let entity_type = self.get_entity().entity_type;
        (
            entity_type
                .small_fall_sound
                .unwrap_or(Sound::EntityGenericSmallFall),
            entity_type
                .big_fall_sound
                .unwrap_or(Sound::EntityGenericBigFall),
        )
    }

    /// Vanilla `isFlapping`: whether moving through the air plays `on_flap` and emits `FLAP`.
    fn is_flapping(&self) -> bool {
        false
    }

    fn is_affected_by_blocks(&self) -> bool {
        self.get_entity().is_affected_by_blocks()
    }

    /// Vanilla `onFlap`.
    fn on_flap(&self) {}

    /// Vanilla `isOnRails`: rail-riding entities step even when not on the ground.
    fn is_on_rails(&self) -> bool {
        false
    }

    /// Custom Y-axis velocity drag multiplier applied during `travel_in_air`.
    /// Bats return `Some(0.6)` to match vanilla's `travel()` override.
    fn get_y_velocity_drag(&self) -> Option<f64> {
        None
    }

    fn java_spawn_metadata(&self, version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        if version < JavaMinecraftVersion::V_1_9 {
            let entity = self.get_entity();
            let shared_flags = entity.flags.load(Ordering::Relaxed);
            return (shared_flags != 0).then(|| {
                // (0 << 5) | 0 = 0 (type: byte, index: 0 flags), value, 127 (terminator)
                Box::<[u8]>::from([0x00u8, shared_flags as u8, 127u8])
            });
        }
        self.get_mob().map_or_else(
            || {
                let entity = self.get_entity();
                let shared_flags = entity.flags.load(Ordering::Relaxed);
                (shared_flags != 0).then(|| {
                    let mut buf = Vec::new();
                    let _ = Metadata::new(
                        pumpkin_data::tracked_data::entity::DATA_SHARED_FLAGS_ID,
                        shared_flags,
                    )
                    .write(&mut buf, &version);
                    buf.put_u8(255);
                    buf.into_boxed_slice()
                })
            },
            |mob| mob.mob_java_spawn_metadata(version),
        )
    }

    /// Emits Bedrock spawn packets. Tracked pairing sends the current passenger links separately.
    fn send_bedrock_spawn_packets(
        &self,
        client: &BedrockClient,
        tracked: bool,
        send: &mut dyn FnMut(bytes::Bytes),
    ) {
        let entity = self.get_entity();
        let runtime_id = entity.entity_id as u64;
        let identifier = self
            .get_mob()
            .and_then(mob::Mob::mob_bedrock_identifier)
            .unwrap_or_else(|| entity_type_to_bedrock_identifier(entity.entity_type));
        let mut metadata = entity.bedrock_metadata();
        if let Some(extra_meta) = self.entity_bedrock_spawn_metadata() {
            metadata.merge(extra_meta);
        }
        if let Some(mob) = self.get_mob()
            && let Some(mob_metadata) = mob.mob_bedrock_spawn_metadata()
        {
            metadata.merge(mob_metadata);
        }
        // The Bedrock client needs the horse actor definition and jump strength
        // to charge a mounted jump instead of requesting a dismount.
        let mut attributes_list = Vec::new();
        let mut actor_type = identifier.to_string();
        if entity.uses_horse_jump()
            && let Some(living) = self.get_living_entity()
        {
            if !identifier.contains(':') {
                actor_type = format!("minecraft:{identifier}");
            }
            attributes_list.push(pumpkin_protocol::bedrock::client::SyncedAttribute {
                attribute_name: "minecraft:horse.jump_strength".into(),
                min_value: 0.0,
                current_value: living
                    .get_attribute_value(&pumpkin_data::attributes::Attributes::JUMP_STRENGTH)
                    as f32,
                max_value: 2.0,
            });
        }
        let packet = CAddActor {
            target_actor_id: VarLong(runtime_id as i64),
            target_runtime_id: VarULong(runtime_id),
            actor_type,
            position: self.bedrock_pos().to_f32_lossy(),
            velocity: entity.velocity.load().to_f32_lossy(),
            rotation: Vector2::new(
                entity.pitch.load(),
                entity.yaw.load() + entity.bedrock_yaw_offset(),
            ),
            y_head_rotation: entity.head_yaw.load() + entity.bedrock_yaw_offset(),
            y_body_rotation: entity.body_yaw.load() + entity.bedrock_yaw_offset(),
            attributes_list,
            actor_data: metadata,
            synced_properties: self
                .get_mob()
                .map_or_else(PropertySyncData::default, mob::Mob::mob_bedrock_properties),
            actor_links: if tracked {
                Vec::new()
            } else {
                entity.bedrock_actor_links()
            },
            passenger_of_block: None,
        };
        if let Ok(data) = client.serialize_packet(&packet) {
            send(data);
        }
    }

    /// Emits the entity's Java spawn packets through the caller's sender.
    fn send_java_spawn_packets(&self, client: &JavaClient, send: &mut dyn FnMut(bytes::Bytes)) {
        let entity = self.get_entity();
        let metadata = self.java_spawn_metadata(CURRENT_MC_VERSION);
        let mut spawn_packet = entity.create_spawn_packet();
        spawn_packet.data = self.java_spawn_data();
        if let Ok(data) = client.serialize_packet(&spawn_packet) {
            send(data);
        }
        if let Some(meta) = metadata {
            let meta_packet = CSetEntityMetadata::new(entity.entity_id.into(), meta);
            if let Ok(meta_data) = client.serialize_packet(&meta_packet) {
                send(meta_data);
            }
        }
        if let Some(holder) = entity.get_leash_holder() {
            let packet = pumpkin_protocol::java::client::play::CSetEntityLink::new(
                entity.entity_id,
                holder.get_entity().entity_id,
                true,
            );
            if let Ok(data) = client.serialize_packet(&packet) {
                send(data);
            }
        }
    }

    /// An explosion may still own a cause that has left the world.
    fn damage_from_explosion(
        &self,
        caller: &dyn EntityBase,
        amount: f32,
        explosion: &Explosion<'_>,
    ) -> bool {
        self.damage_with_context(
            caller,
            amount,
            explosion.damage_type(),
            None,
            explosion.source(),
            explosion.indirect_source(),
        )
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
        if let Some(living) = caller.get_living_entity() {
            return living.damage_with_context(
                caller,
                amount,
                damage_type,
                position,
                source,
                cause,
            );
        }
        false
    }

    /// Called when a player right-clicks this entity with an item.
    /// Called when a player right-clicks this entity with an item.
    /// Returns true if the interaction was handled.
    fn interact(&self, _player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        false
    }

    fn interact_with_hand(
        &self,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
        hand: pumpkin_util::Hand,
    ) -> Option<bool> {
        interact_with_shears(self, player, item_stack, hand)
    }

    fn set_on_fire_for(&self, seconds: f32) {
        let entity = self.get_entity();
        // Exclude fire-immune entities (ex. certain items) from burn damage
        if !entity.is_fire_immune() {
            self.set_on_fire_for_ticks((seconds * 20.0).floor() as u32);
        }
    }

    fn set_on_fire_for_ticks(&self, ticks: u32) {
        let entity = self.get_entity();
        let ticks = self.get_living_entity().map_or_else(
            || {
                entity
                    .world
                    .load()
                    .get_entity_by_id(entity.entity_id)
                    .and_then(|owner| owner.get_living_entity().map(|l| l.burning_ticks(ticks)))
                    .unwrap_or(ticks)
            },
            |living| living.burning_ticks(ticks),
        );
        let mut event = crate::plugin::api::events::entity::entity_combust::EntityCombustEvent::new(
            entity.entity_id,
            ticks as f32 / 20.0,
        );
        if let Some(server) = entity.world.load().server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        if entity.fire_ticks.load(Ordering::Relaxed) < ticks as i32 {
            entity.fire_ticks.store(ticks as i32, Ordering::Relaxed);
        }
        // TODO: defrost
    }

    /// Called when a player collides with an entity
    fn on_player_collision(&self, _player: &Arc<Player>) {}

    /// When false, world tick skips the player-touch scan for this entity.
    fn receives_player_touch(&self) -> bool {
        false
    }

    fn is_passenger(&self) -> bool {
        self.get_entity().has_vehicle()
    }

    fn can_ride(&self, _vehicle: &dyn EntityBase) -> bool {
        let entity = self.get_entity();
        !entity.is_sneaking()
            && entity
                .behavior
                .as_ref()
                .is_none_or(|behavior| behavior.can_ride())
            && entity.riding_cooldown.load(Ordering::Relaxed) <= 0
    }

    fn is_vehicle(&self) -> bool {
        self.get_entity().has_passengers()
    }

    fn has_passenger(&self, other: &dyn EntityBase) -> bool {
        self.get_entity()
            .has_passenger(other.get_entity().entity_id)
    }

    /// Vanilla `Entity.getRootVehicle`: walk up the ride chain.
    fn root_vehicle_id(&self) -> i32 {
        self.get_entity().root_vehicle_id()
    }

    /// Vanilla `Entity.isPassengerOfSameVehicle`.
    fn is_passenger_of_same_vehicle(&self, other: &dyn EntityBase) -> bool {
        self.root_vehicle_id() == other.root_vehicle_id()
    }

    /// Vanilla `getDismountLocationForPassenger`.
    fn dismount_location_for_passenger(&self, _passenger: &dyn EntityBase) -> Vector3<f64> {
        dismount_helper::vehicle_top(self.get_entity())
    }

    /// Vanilla `MinecartCollisionContext`: blocks whose collision this entity ignores.
    fn ignored_block_collisions(&self) -> Option<(BlockPos, Option<BlockPos>)> {
        None
    }

    /// Vanilla `NewMinecartBehavior.lerpSteps`: the track steps the tracker sends instead of
    /// move packets.
    fn take_minecart_lerp_steps(
        &self,
        _teleport_epoch: u64,
    ) -> Option<Vec<pumpkin_protocol::java::client::play::MinecartStep>> {
        None
    }

    /// Vanilla `getKnownMovement`: a player's last client move, or its vehicle's when it
    /// doesn't steer; a vehicle steered by a player moves as that player.
    fn known_movement(&self) -> Vector3<f64> {
        let base = self.get_entity();
        if self.get_player().is_some() {
            if let Some(vehicle) = base.get_vehicle()
                && vehicle
                    .get_controlling_passenger()
                    .is_none_or(|controller| controller.get_entity().entity_id != base.entity_id)
            {
                return vehicle.known_movement();
            }
            return base.movement.load();
        }
        if base.is_alive()
            && let Some(controller) = self.get_controlling_passenger()
            && controller.get_player().is_some()
        {
            return controller.known_movement();
        }
        base.velocity.load()
    }

    /// Vanilla `checkFallDamage` after a move.
    fn check_fall_damage(&self, caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        if let Some(living) = self.get_living_entity() {
            living.fall(caller, y_motion, on_ground);
        } else {
            self.get_entity()
                .check_fall_damage(caller, y_motion, on_ground);
        }
    }

    /// Vanilla `causeFallDamage`.
    fn cause_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
    ) -> bool {
        self.cause_fall_damage_from(caller, fall_distance, damage_modifier, DamageType::FALL)
    }

    /// Vanilla `causeFallDamage` with a damage source other than `fall`, such as `stalagmite`.
    fn cause_fall_damage_from(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        self.get_living_entity().map_or_else(
            || {
                self.get_entity()
                    .cause_fall_damage(fall_distance, damage_modifier, damage_type)
            },
            |living| {
                living.handle_fall_damage_from(caller, fall_distance, damage_modifier, damage_type)
            },
        )
    }

    fn move_entity(&self, caller: &dyn EntityBase, motion: Vector3<f64>) {
        self.move_by(caller, MoverType::SelfMove, motion);
    }

    /// Vanilla `move(moverType, motion)`.
    fn move_by(&self, caller: &dyn EntityBase, mover: MoverType, motion: Vector3<f64>) {
        self.get_entity().move_by(caller, mover, motion);
    }

    fn move_by_shulker(&self, caller: &dyn EntityBase, motion: Vector3<f64>) {
        self.move_by(caller, MoverType::Shulker, motion);
    }

    fn on_started_riding(&self) {}

    /// State only. A switch runs this under the riding locks before publishing the new link.
    fn on_stopped_riding(&self) {}

    /// Sets the custom name and notifies mobs that react to renames (e.g. `Vindicator.setCustomName`).
    fn set_custom_name(&self, name: TextComponent) {
        self.get_entity().set_custom_name(name.clone());
        if let Some(mob) = self.get_mob() {
            mob.on_custom_name_changed(&name);
        }
    }

    fn is_pushable(&self) -> bool {
        false
    }

    /// Vanilla `Entity.push(Vec3)`, including a mob's push override.
    fn push_by(&self, impulse: Vector3<f64>) {
        if self.apply_push_impulse(impulse) {
            let entity = self.get_entity();
            entity.velocity_dirty.store(true, Ordering::SeqCst);
            if self.get_player().is_some() {
                entity
                    .push_impulse
                    .store(entity.push_impulse.load() + impulse);
            }
        }
    }

    fn accepts_push_impulses(&self) -> bool {
        self.get_mob()
            .is_none_or(mob::Mob::mob_accepts_push_impulses)
    }

    /// Applies a push. The caller handles velocity synchronization.
    fn apply_push_impulse(&self, impulse: Vector3<f64>) -> bool {
        if !self.accepts_push_impulses() {
            return false;
        }
        let entity = self.get_entity();
        entity.velocity.store(entity.velocity.load() + impulse);
        true
    }

    /// Vanilla `LivingEntity.onClimbable`.
    fn on_climbable(&self) -> bool {
        self.get_living_entity()
            .is_some_and(living::LivingEntity::on_climbable)
    }

    fn is_ignoring_block_triggers(&self) -> bool {
        self.get_mob().is_some_and(mob::Mob::ignores_block_triggers)
    }

    fn can_push_contact(&self, _other: &dyn EntityBase) -> bool {
        true
    }

    /// Extra tick reach for a vehicle that applies block contact effects.
    fn vehicle_contact_tick_reach(&self) -> Option<f64> {
        None
    }

    /// Whether vehicle tick behavior can reach beyond the island planner's bounds.
    fn vehicle_requires_serial_tick(&self) -> bool {
        false
    }

    fn vehicle_dismount_position(
        &self,
        passenger: &dyn EntityBase,
        still_current: &dyn Fn() -> bool,
    ) -> Option<Vector3<f64>> {
        still_current().then(|| self.dismount_location_for_passenger(passenger))
    }

    fn push(&self, entity: &dyn EntityBase) {
        push_entity(self, entity);
    }

    fn on_hit(&self, _hit: crate::entity::projectile::ProjectileHit) {}

    fn set_paddle_state(&self, _left: bool, _right: bool) {}

    fn is_in_love(&self) -> bool {
        false
    }

    fn is_breeding_ready(&self) -> bool {
        false
    }

    fn reset_love(&self) {}

    fn set_breeding_cooldown(&self, _ticks: i32) {}

    fn is_panicking(&self) -> bool {
        false
    }

    fn get_entity(&self) -> &Entity;

    fn get_living_entity(&self) -> Option<&LivingEntity>;

    /// Whether this entity takes damage from water.
    fn is_sensitive_to_water(&self) -> bool {
        self.get_mob().is_some_and(mob::Mob::is_sensitive_to_water)
    }

    /// Whether gameplay treats this entity as burning. Mobs like the blaze override it.
    fn is_on_fire(&self) -> bool {
        self.get_mob()
            .map_or_else(|| self.get_entity().is_on_fire(), mob::Mob::is_on_fire)
    }

    /// Puts out the fire, with the hiss if it was burning.
    fn extinguish_fire(&self) {
        let entity = self.get_entity();
        if self.is_on_fire() {
            // Played through the world, so silent entities still hiss.
            let pitch = (rand::random::<f32>() - rand::random::<f32>()).mul_add(0.4, 1.6);
            entity.world.load().play_sound_fine(
                Sound::EntityGenericExtinguishFire,
                self.sound_source(),
                &entity.pos.load(),
                0.7,
                pitch,
            );
        }
        entity.extinguish();
    }

    fn cast_any(&self) -> &dyn std::any::Any;

    fn get_item_entity(&self) -> Option<&ItemEntity> {
        None
    }

    fn get_player(&self) -> Option<&Player> {
        None
    }

    /// Should return the name of the entity without click or hover events.
    fn get_name(&self) -> TextComponent {
        let entity = self.get_entity();
        entity
            .custom_name
            .load()
            .as_ref()
            .clone()
            .unwrap_or_else(|| self.get_type_name())
    }

    /// The name of an entity without a custom name.
    fn get_type_name(&self) -> TextComponent {
        let key = format!(
            "entity.minecraft.{}",
            self.get_entity().entity_type.resource_name
        );
        TextComponent::translate_cross(key.clone(), key, [])
    }

    fn get_display_name(&self) -> TextComponent {
        self.get_display_name_with_team(self.get_team().as_ref())
    }

    fn get_display_name_with_team(
        &self,
        team: Option<&crate::world::scoreboard::Team>,
    ) -> TextComponent {
        let entity = self.get_entity();
        let raw_name = self.get_name();
        let mut name = crate::world::scoreboard::Team::format_member_name(team, raw_name.clone());
        name = name.hover_event(HoverEvent::show_entity(
            entity.entity_uuid.to_string(),
            entity.entity_type.resource_name.into(),
            Some(raw_name),
        ));
        name = name.insertion(entity.entity_uuid.to_string());
        name
    }

    /// Side effects of a subclass's removal, run once as the entity is removed from its world.
    fn on_remove(&self, _reason: RemovalReason) {}

    /// Kills the Entity.
    fn kill(&self, caller: &dyn EntityBase) {
        if self.get_living_entity().is_some() {
            caller.damage(caller, f32::MAX, DamageType::GENERIC_KILL);
        } else {
            // TODO this should be removed once all entities are implemented
            self.get_entity().remove();
        }
    }

    fn get_experience_reward(&self, _killer: Option<&dyn EntityBase>) -> u32 {
        0
    }

    fn should_drop_loot(&self) -> bool {
        self.get_living_entity()
            .is_none_or(LivingEntity::should_drop_loot)
    }

    fn should_drop_experience(&self) -> bool {
        self.get_living_entity()
            .is_none_or(LivingEntity::should_drop_experience)
    }

    fn get_base_experience_reward(&self) -> u32 {
        0
    }
}

/// Requests made by a carrier callback must win over the original move,
/// including for nested riders whose own callbacks have not run yet.
pub(crate) type PassengerTeleports = Arc<rustc_hash::FxHashMap<i32, PassengerRevision>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PassengerRevision {
    riding: u64,
    teleport: u64,
}

/// Capture the replacement before publication. A later sibling's event can
/// move it again before the carrier is ready to restore the seat.
struct TransferredEntity {
    entity: Arc<dyn EntityBase>,
    revision: PassengerRevision,
    epoch: u64,
}

impl TransferredEntity {
    fn current(&self) -> bool {
        let entity = self.entity.get_entity();
        !entity.is_removed()
            && entity.passenger_revision() == self.revision
            && entity.portal_epoch.load(Ordering::Acquire) == self.epoch
    }
}

/// A passenger keeps its approved destination even if its seat is lost.
#[derive(Clone)]
pub(crate) enum TransferRole {
    Root,
    Passenger(Option<TransferredSeat>),
}

/// Keep forced seats and their order when siblings finish in different turns.
#[derive(Clone)]
pub(crate) struct TransferredSeat {
    vehicle_id: i32,
    teleport: u64,
    epoch: u64,
    order: Arc<[uuid::Uuid]>,
}

impl TransferredSeat {
    pub(crate) fn vehicle(&self, world: &World) -> Option<Arc<dyn EntityBase>> {
        world.get_entity_by_id(self.vehicle_id).filter(|vehicle| {
            let base = vehicle.get_entity();
            !base.is_removed() && self.current(base)
        })
    }

    pub(crate) fn current(&self, vehicle: &Entity) -> bool {
        vehicle.entity_id == self.vehicle_id
            && vehicle.teleport_revision() == self.teleport
            && vehicle.portal_epoch.load(Ordering::Acquire) == self.epoch
    }

    #[cfg(test)]
    pub(crate) fn capture(vehicle: &Entity, order: Arc<[uuid::Uuid]>) -> Self {
        Self {
            vehicle_id: vehicle.entity_id,
            teleport: vehicle.teleport_revision(),
            epoch: vehicle.portal_epoch.load(Ordering::Acquire),
            order,
        }
    }
}

#[derive(Clone, Copy)]
enum TransferOrigin<'a> {
    Direct {
        request: u64,
        // Only a command resumed from the regional queue owns a ticket.
        ticket: Option<&'a Arc<pumpkin_world::level::FetchTicket>>,
    },
    Passenger {
        teleport_revision: u64,
        revision: u64,
        epoch: u64,
        retry: &'a std::cell::Cell<bool>,
        ticket: Option<&'a Arc<pumpkin_world::level::FetchTicket>>,
    },
    Approved {
        teleport_revision: u64,
        revision: u64,
        epoch: u64,
        role: &'a TransferRole,
        ticket: Option<&'a Arc<pumpkin_world::level::FetchTicket>>,
    },
}

/// Where vanilla `Entity.teleport` left the entity.
pub enum Teleported {
    /// It moved within its world and is still itself.
    WithinWorld,
    /// It changed world and this copy replaced it there.
    ToWorld(Arc<dyn EntityBase>),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RemovalReason {
    Killed,
    Discarded,
    UnloadedToChunk,
    UnloadedWithPlayer,
    ChangedDimension,
}

impl RemovalReason {
    #[must_use]
    pub const fn should_destroy(&self) -> bool {
        match self {
            Self::Killed | Self::Discarded => true,
            Self::UnloadedToChunk | Self::UnloadedWithPlayer | Self::ChangedDimension => false,
        }
    }

    #[must_use]
    pub const fn should_save(&self) -> bool {
        match self {
            Self::Killed | Self::Discarded | Self::UnloadedWithPlayer | Self::ChangedDimension => {
                false
            }
            Self::UnloadedToChunk => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassengerRemoval {
    Dismount,
    Teleport,
    VehicleRemoved,
}

// Reserve the exit until its link update has been published. A rejected
// packet or an interrupted listener must not leave the rider movement-locked.
struct PendingTeleport<T: std::ops::Deref<Target: EntityBase>> {
    passenger: T,
    id: VarInt,
    revision: u64,
    queued: bool,
}

impl<T: std::ops::Deref<Target: EntityBase>> Drop for PendingTeleport<T> {
    fn drop(&mut self) {
        if !self.queued
            && let Some(player) = self.passenger.get_player()
        {
            let mut awaiting = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(client) = player.client.bedrock()
                && player.is_changing_dimension.load(Ordering::Relaxed)
                && !client.is_closed()
                && awaiting.as_ref().is_some_and(|(id, _)| *id == self.id)
            {
                // A new mount can supersede the unsent arrival on the next input.
                // Keep the revision from before the callback, even after relocation.
                if client.sent_teleport_revision(self.id).is_none() {
                    *awaiting = Some((self.id, player.get_entity().pos.load()));
                    client.retry_arrival(self.id, self.revision);
                }
                return;
            }
            player.finish_riding_teleport(&mut awaiting, self.id, None);
        }
    }
}

impl PendingTeleport<Arc<dyn EntityBase>> {
    fn send(
        mut self,
        world: &World,
        before: Vector3<f64>,
        packet: &CPlayerPosition,
        exit: crate::net::java::RidingPosition,
    ) {
        let Some(player) = self.passenger.get_player() else {
            return;
        };
        let entity = player.get_entity();
        let revision = self.revision;
        let current = || {
            !entity.is_removed()
                && entity.riding_revision() == revision
                && std::ptr::eq(world, entity.world.load().as_ref())
                && player.teleport_id_count.load(Ordering::Acquire) == self.id.0
                && entity.pos.load() == packet.position
        };
        let sync_exit = || {
            let awaiting = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *awaiting == Some((self.id, packet.position)) {
                player.sync_detached_exit(world, self.id.0, revision);
                drop(awaiting);
                player.finish_vehicle_exit(world, self.id.0, revision, before);
            }
        };
        if !current() {
            sync_exit();
            return;
        }
        self.queued = match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                client.try_send_riding_position(packet, player, before, revision, exit)
            }
            ClientPlatform::Bedrock(client) => client.try_send_teleport_position(
                player,
                self.id,
                revision,
                || player.sync_detached_exit(world, self.id.0, revision),
                current,
            ),
            ClientPlatform::SimulatedPlayer(_) => return,
        };
        if !self.queued {
            sync_exit();
        } else if player.client.bedrock().is_some() {
            player.finish_vehicle_exit(world, self.id.0, revision, before);
        }
    }
}

struct RidingGuard<'a>(&'a AtomicBool);

impl Drop for RidingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassengerMount<'a> {
    Gameplay,
    Automatic,
    Restoration,
    Transfer(&'a [uuid::Uuid]),
}

#[derive(Clone, Copy)]
struct CommittedPassengerMount {
    revision: u64,
    first_passenger: bool,
    stood: bool,
    displaced_driver: Option<i32>,
    java_placement_baseline: Option<(Vector3<f64>, i32)>,
}

// IMPORTANT: have that 1 and not 0 because fetch_add returns previous value and 0 would be invalid
static CURRENT_ID: AtomicI32 = AtomicI32::new(1);

/// Position, motion and packed rotation for spawn packets.
struct SpawnState {
    pos: Vector3<f64>,
    velocity: Vector3<f64>,
    pitch: u8,
    yaw: u8,
    head_yaw: u8,
}

const LEASH_AXIS_ELASTICITY: Vector3<f64> = Vector3::new(0.8, 0.2, 0.8);
const LEASH_TORSIONAL_ELASTICITY: f64 = 10.0;
const LEASH_STIFFNESS: f64 = 0.11;
const ENTITY_ATTACHMENT_POINT: Vector3<f64> = Vector3::new(0.0, 0.5, 0.5);
const LEASHER_ATTACHMENT_POINT: Vector3<f64> = Vector3::new(0.0, 0.5, 0.0);
const SHARED_QUAD_ATTACHMENT_POINTS: [Vector3<f64>; 4] = [
    Vector3::new(-0.5, 0.5, 0.5),
    Vector3::new(-0.5, 0.5, -0.5),
    Vector3::new(0.5, 0.5, -0.5),
    Vector3::new(0.5, 0.5, 0.5),
];

const LEASHABLE_SCAN_SIZE: f64 = 32.0;

/// The player behind `entity` when a teleport to `world` changes its world. That move
/// runs as a task, so [`EntityBase::teleport_with_cause`] only starts it.
pub fn player_changing_world(entity: &dyn EntityBase, world: &Arc<World>) -> Option<Arc<Player>> {
    let player = entity.get_player()?;
    let current_world = player.world();
    if Arc::ptr_eq(&current_world, world) {
        return None;
    }
    current_world.get_player_by_uuid(player.gameprofile.id)
}

pub fn can_have_a_leash_attached_to(leashee: &dyn EntityBase, holder: &dyn EntityBase) -> bool {
    let entity = leashee.get_entity();
    let holder = holder.get_entity();
    entity.entity_id != holder.entity_id
        && entity.leash_distance_to(holder) <= leashee.leash_snap_distance()
        && leashee.get_mob().is_none_or(mob::Mob::can_be_leashed)
}

pub fn leashable_in_area(
    world: &World,
    center: Vector3<f64>,
    holder_id: i32,
) -> Vec<Arc<dyn EntityBase>> {
    let half = Vector3::new(
        LEASHABLE_SCAN_SIZE / 2.0,
        LEASHABLE_SCAN_SIZE / 2.0,
        LEASHABLE_SCAN_SIZE / 2.0,
    );
    world
        .get_entities_at_box(&BoundingBox::new(center - half, center + half))
        .into_iter()
        .filter(|other| {
            other
                .get_entity()
                .get_leash_holder()
                .is_some_and(|holder| holder.get_entity().entity_id == holder_id)
        })
        .collect()
}

/// Rotates `vector` around the Y axis.
pub(crate) fn y_rot(vector: Vector3<f64>, angle: f32) -> Vector3<f64> {
    let cos = f64::from(pumpkin_util::math::cos(angle));
    let sin = f64::from(pumpkin_util::math::sin(angle));
    Vector3::new(
        vector.x * cos + vector.z * sin,
        vector.y,
        vector.z * cos - vector.x * sin,
    )
}

/// Attachment points for the entity's current pose and age, and the scale they grow with.
fn attachments_of(entity: &(impl EntityBase + ?Sized)) -> (&'static EntityAttachments, f64) {
    let base = entity.get_entity();
    let entity_type = base.entity_type;
    let living = entity.get_living_entity();
    let baby = living.is_some_and(LivingEntity::is_baby);
    let attachments = entity_type
        .pose_dimensions(base.pose.load(), baby)
        .map(|pose| &pose.attachments)
        .or_else(|| entity_type.baby_attachments.as_ref().filter(|_| baby))
        .unwrap_or(&entity_type.attachments);
    // The scale the current dimensions were built with, like vanilla's scaled attachments
    (attachments, f64::from(base.scale.load()))
}

pub(crate) fn attachment_point(point: [f64; 3], scale: f64, yaw: f32) -> Vector3<f64> {
    let [x, y, z] = point;
    y_rot(Vector3::new(x, y, z) * scale, -yaw.to_radians())
}

pub(crate) fn average_passenger_attachment(entity: &(impl EntityBase + ?Sized)) -> Vector3<f64> {
    let (attachments, scale) = attachments_of(entity);
    let points = attachments.passenger;
    if points.is_empty() {
        return Vector3::default();
    }
    points.iter().fold(Vector3::default(), |sum, point| {
        sum + Vector3::new(point[0], point[1], point[2])
    }) * (scale / points.len() as f64)
}

pub fn default_passenger_attachment_point(
    vehicle: &dyn EntityBase,
    index: usize,
) -> Option<Vector3<f64>> {
    let (seats, scale) = attachments_of(vehicle);
    let seat = *seats.passenger.get(index).or(seats.passenger.last())?;
    Some(attachment_point(
        seat,
        scale,
        vehicle.get_entity().yaw.load(),
    ))
}

struct SeatCommit<'a> {
    position: Vector3<f64>,
    old_block: Option<BlockPos>,
    revision: u64,
    riders: std::sync::MutexGuard<'a, Vec<Arc<dyn EntityBase>>>,
}

/// Moves `passenger` onto its seat on `vehicle`.
pub fn position_rider(vehicle: &dyn EntityBase, passenger: &dyn EntityBase) {
    if let Some(commit) = prepare_rider_position(vehicle, passenger)
        && let Some(SeatCommit {
            old_block: old,
            revision,
            riders,
            ..
        }) = commit()
    {
        drop(riders);
        let rider = passenger.get_entity();
        if let Some(old) = old
            && let Some(behavior) = &rider.behavior
        {
            behavior.on_position_changed(rider, old);
        }
        if rider.riding_revision() == revision {
            vehicle.on_rider_positioned(passenger);
        }
    }
}

fn prepare_rider_position<'a>(
    vehicle: &'a dyn EntityBase,
    passenger: &'a dyn EntityBase,
) -> Option<impl FnOnce() -> Option<SeatCommit<'a>> + 'a> {
    let vehicle_entity = vehicle.get_entity();
    let passenger_entity = passenger.get_entity();
    let (index, count, revision) = {
        let riders = vehicle_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = riders
            .iter()
            .position(|other| std::ptr::eq(other.get_entity(), passenger_entity))?;
        (index, riders.len(), passenger_entity.riding_revision())
    };
    let seat = vehicle
        .passenger_attachment_point(passenger, index)
        .or_else(|| default_passenger_attachment_point(vehicle, index))?;
    let offset = passenger
        .vehicle_attachment_point(vehicle)
        .unwrap_or_else(|| {
            let (own, own_scale) = attachments_of(passenger);
            attachment_point(own.vehicle, own_scale, passenger_entity.yaw.load())
        });
    let position = vehicle_entity.pos.load() + seat - offset;
    let position = passenger_entity
        .behavior
        .as_ref()
        .map_or(position, |behavior| {
            behavior.position(passenger_entity, position)
        });
    let update = passenger_entity.prepare_position(position, true);
    Some(move || {
        // Both attachment hooks can reenter riding code. A second boat rider
        // changes the first seat even if its occupant and index stay the same.
        let riders = vehicle_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if riders.len() != count
            || !std::ptr::eq(riders[index].get_entity(), passenger_entity)
            || passenger_entity.riding_revision() != revision
            || passenger_entity
                .get_vehicle()
                .is_none_or(|current| !std::ptr::eq(current.get_entity(), vehicle_entity))
        {
            return None;
        }
        // Seat replacement needs this same list. Release it before any callbacks.
        let old = update.map(|apply| apply());
        Some(SeatCommit {
            position,
            old_block: old,
            revision,
            riders,
        })
    })
}

/// Places every rider of `vehicle`, and their riders, after the vehicle has moved.
pub fn position_riders(vehicle: &dyn EntityBase) {
    let passengers = vehicle.get_entity().passenger_snapshot();
    for passenger in passengers {
        position_rider(vehicle, passenger.as_ref());
        position_riders(passenger.as_ref());
    }
}

/// The end of a ridden entity's own tick: it stays on its seat and builds no fall.
pub fn ride_tick(entity: &dyn EntityBase) {
    let Some(vehicle) = entity.get_entity().get_vehicle() else {
        return;
    };
    // tick_entity already cleared the incoming motion before gameplay.
    finish_ride_tick(vehicle.as_ref(), entity);
    if let Some(mob) = entity.get_mob() {
        mob.mob_ride_tick();
    }
}

/// Java Player.rideTick checks the last accepted input after packet processing.
/// Bedrock handles the exit with its authoritative input packet.
pub(crate) fn tick_player_passenger(vehicle: &dyn EntityBase, player: &Player) {
    let rider = player.get_entity();
    if player.client.java().is_some()
        && rider.is_sneaking()
        && rider
            .get_vehicle()
            .is_some_and(|current| std::ptr::eq(current.get_entity(), vehicle.get_entity()))
    {
        vehicle.get_entity().remove_passenger(rider.entity_id);
    }
    // A cancelled exit still needs a seat update. A successful exit or a
    // callback remount no longer has a seat on the old vehicle.
    finish_ride_tick(vehicle, player);
}

/// LivingEntity.rideTick resets accumulated fall distance after positioning.
/// An attachment hook can dismount or remount the rider while resolving the seat.
fn finish_ride_tick(vehicle: &dyn EntityBase, passenger: &dyn EntityBase) {
    let rider = passenger.get_entity();
    let revision = rider.riding_revision();
    position_rider(vehicle, passenger);
    if passenger.get_living_entity().is_some()
        && revision == rider.riding_revision()
        && rider
            .get_vehicle()
            .is_some_and(|current| std::ptr::eq(current.get_entity(), vehicle.get_entity()))
    {
        rider.fall_distance.store(0.0);
    }
}

/// Vanilla `rideTick` for every rider of a root vehicle, top-down once all entities have
/// ticked, so riders in other tick islands never race their vehicle.
pub fn ride_tick_riders(vehicle: &dyn EntityBase) {
    let passengers = vehicle.get_entity().passenger_snapshot();
    for passenger in passengers {
        if let Some(player) = passenger.get_player() {
            tick_player_passenger(vehicle, player);
        } else {
            ride_tick(passenger.as_ref());
        }
        ride_tick_riders(passenger.as_ref());
    }
}

fn holder_movement(entity: &dyn EntityBase) -> Vector3<f64> {
    if entity
        .get_mob()
        .is_some_and(|mob| mob.get_mob_entity().is_no_ai())
    {
        Vector3::new(0.0, 0.0, 0.0)
    } else {
        entity.known_movement()
    }
}

/// What a leash did this tick, see [`Entity::tick_leash`].
pub enum LeashTick {
    NotLeashed,
    Snapped,
    Elastic(Arc<dyn EntityBase>),
    CloseRange(Arc<dyn EntityBase>),
}

/// Represents a non-living Entity (e.g. Item, Egg, Snowball...)
#[repr(C)]
pub struct Entity {
    /// A unique identifier for the entity
    pub entity_id: i32,
    teleport_revision: AtomicU64,
    part_of: Option<i32>,
    /// A persistent, unique identifier for the entity
    pub entity_uuid: uuid::Uuid,
    /// The type of entity (e.g., player, zombie, item)
    pub entity_type: &'static EntityType,
    /// The world in which the entity exists.
    /// Uses `ArcSwap` to allow atomic updates when changing dimensions.
    pub world: ArcSwap<World>,
    /// The entity's current position in the world
    pub pos: AtomicCell<Vector3<f64>>,
    /// The last known position of the entity.
    pub last_pos: AtomicCell<Vector3<f64>>,
    /// The last movement vector
    pub movement: AtomicCell<Vector3<f64>>,
    /// The entity's position rounded to the nearest block coordinates
    pub block_pos: AtomicCell<BlockPos>,
    /// The block supporting the entity
    pub supporting_block_pos: AtomicCell<Option<BlockPos>>,
    /// Vanilla `onGroundNoBlocks`: on the ground last time without a supporting block found.
    on_ground_no_blocks: AtomicBool,
    /// The chunk containing the entity's current position.
    pub chunk_pos: EntityChunkPos,
    /// Indicates whether the entity is sneaking
    pub sneaking: AtomicBool,
    /// Indicates whether the entity is sprinting
    pub sprinting: AtomicBool,
    /// Indicates whether the entity is swimming
    pub swimming: AtomicBool,
    /// Indicates whether the entity is invisible
    pub invisible: AtomicBool,
    /// Indicates whether the entity is glowing
    pub glowing: AtomicBool,
    pub has_glowing_tag: AtomicBool,
    pub glowing_from_effect: AtomicBool,
    /// Indicates whether the entity is flying due to a fall
    pub fall_flying: AtomicBool,
    /// The entity's current velocity vector, aka knockback
    pub velocity: EntityVelocity,
    /// Tracks a horizontal collision
    pub horizontal_collision: AtomicBool,
    pub vertical_collision: AtomicBool,
    pub(crate) vertical_collision_below: AtomicBool,
    vehicle_movements: Option<std::sync::Mutex<vehicle::movement_history::MovementHistory>>,
    /// Indicates whether the entity is on the ground (may not always be accurate).
    pub on_ground: AtomicBool,
    /// Indicates whether the entity is touching water
    pub touching_water: AtomicBool,
    /// Indicates the fluid height
    pub water_height: AtomicCell<f64>,
    /// Indicates whether the entity is touching lava
    pub touching_lava: AtomicBool,
    /// Indicates the fluid height
    pub lava_height: AtomicCell<f64>,
    /// The entity's yaw rotation (horizontal rotation) ← →
    pub yaw: AtomicCell<f32>,
    /// The entity's head yaw rotation (horizontal rotation of the head)
    pub head_yaw: AtomicCell<f32>,
    /// The entity's body yaw rotation (horizontal rotation of the body)
    pub body_yaw: AtomicCell<f32>,
    /// The entity's pitch rotation (vertical rotation) ↑ ↓
    pub pitch: AtomicCell<f32>,
    /// The entity's current pose (e.g., standing, sitting, swimming).
    pub pose: AtomicCell<EntityPose>,
    /// The bounding box of an entity (hitbox)
    pub bounding_box: EntityBoundingBox,
    pub(crate) behavior: Option<Arc<dyn EntityBehavior>>,
    ///The size (width and height) of the bounding box
    pub entity_dimension: AtomicCell<EntityDimensions>,
    /// Vanilla `getDefaultDimensions` when it differs from the type size (baby, slime, ...)
    default_dimensions: AtomicCell<Option<EntityDimensions>>,
    /// Vanilla `LivingEntity.getScale` (`Attributes.SCALE`). 1.0 for non-living.
    pub scale: AtomicCell<f32>,
    /// Whether this entity is invulnerable to all damage
    pub invulnerable: AtomicBool,
    /// List of damage types this entity is immune to
    pub damage_immunities: std::sync::Mutex<Vec<DamageType>>,
    // Whether the entity is immune to fire (to disable visual fire and fire damage)
    pub fire_immune: AtomicBool,
    pub fire_ticks: AtomicI32,
    pub has_visual_fire: AtomicBool,
    /// The number of ticks the entity has been frozen (in powder snow)
    /// Max is 140 ticks (7 seconds). Increases by 1/tick in powder snow, decreases by 2/tick outside.
    pub frozen_ticks: AtomicI32,
    /// Set during block-collision processing when the entity is touching powder snow.
    pub is_in_powder_snow: AtomicBool,
    /// True if the entity was in powder snow during the previous tick.
    pub was_in_powder_snow: AtomicBool,
    pub removal_reason: AtomicCell<Option<RemovalReason>>,
    // The passengers that entity has
    pub passengers: std::sync::Mutex<Vec<Arc<dyn EntityBase>>>,
    pub(crate) tracking_pairing_lock: std::sync::Mutex<()>,
    /// The vehicle that entity is in. Write it through `set_vehicle`, which keeps `riding` in step.
    pub(crate) vehicle: std::sync::Mutex<Option<Weak<dyn EntityBase>>>,
    /// Whether `vehicle` is set. Sits with the other flags each tick reads, so an entity without
    /// a vehicle never loads the cache line of the mutex.
    riding: AtomicBool,
    pub(crate) transfer_pins: AtomicU32,
    transferring_riders: AtomicBool,
    // Advanced under the vehicle mutex for each new or ended attachment.
    riding_revision: std::sync::atomic::AtomicU64,
    dispatching_exit: AtomicBool,
    /// The entity this entity is attached/leashed to (if any)
    pub leashed_to: std::sync::Mutex<Option<Weak<dyn EntityBase>>>,
    // Saving can happen after the weak holder expires. Read this UUID under `leashed_to`.
    saved_leash_holder: std::sync::Mutex<Option<Box<SavedLeashHolder>>>,
    pub delayed_leash: std::sync::Mutex<Option<DelayedLeash>>,
    /// Spin a taut leash gives the leashed entity, applied to its yaw each tick.
    leash_angular_momentum: AtomicCell<f64>,
    leash_release_cancelled: AtomicBool,
    /// Cooldown before entity can mount again after dismounting
    pub riding_cooldown: AtomicI32,
    /// Vanilla `fallDistance`.
    pub fall_distance: AtomicCell<f64>,
    /// Vanilla `moveDist`, `flyDist` and `nextStep`, which pace step sounds and movement game events.
    pub move_dist: AtomicCell<f32>,
    pub fly_dist: AtomicCell<f32>,
    pub next_step: AtomicCell<f32>,
    crystal_sound_intensity: AtomicCell<f32>,
    last_crystal_sound_play_tick: AtomicI32,
    /// Vanilla `AgeableMob.age`: negative while a baby, counting up to 0.
    pub age: AtomicI32,
    /// Vanilla `tickCount`: ticks since the entity was created.
    pub tick_count: AtomicI32,

    pub current_biome: ArcSwap<&'static Biome>,
    pub last_biome_update_pos: AtomicCell<BlockPos>,

    pub portal_cooldown: AtomicU32,
    // Normal motion cannot supersede an approved portal move. A later teleport can.
    portal_epoch: std::sync::atomic::AtomicU64,

    pub portal_manager: std::sync::Mutex<Option<PortalProcessor>>,
    /// Custom name for the entity
    pub custom_name: ArcSwap<Option<TextComponent>>,
    /// Indicates whether the entity's custom name is visible
    pub custom_name_visible: AtomicBool,
    pub blocks_building: bool,
    pub silent: AtomicBool,
    pub air_supply: AtomicI32,
    pub has_no_gravity: AtomicBool,
    /// Scoreboard tags attached to this entity, managed with `/tag`.
    /// Vanilla allows at most [`MAX_SCOREBOARD_TAGS`] tags per entity.
    pub scoreboard_tags: std::sync::Mutex<HashSet<String>>,
    /// The data send in the Entity Spawn packet
    pub data: AtomicI32,
    /// Stores entity boolean flags (on fire, sneaking, invisible, glowing, etc.)
    pub flags: std::sync::atomic::AtomicI8,
    /// Stores Bedrock-specific entity boolean flags (bit 0-63)
    pub bedrock_flags: std::sync::atomic::AtomicI64,
    /// Stores more Bedrock-specific entity boolean flags (bit 0-63)
    pub bedrock_flags_two: std::sync::atomic::AtomicI64,
    bedrock_metadata_enqueue: std::sync::Mutex<()>,
    bedrock_flags_dirty: AtomicBool,
    leash_dirty: AtomicBool,
    publishing_leash: AtomicBool,
    /// If true, the entity bypasses physics, collisions, and block effects (e.g. spectator, markers, display entities)
    pub no_physics: AtomicBool,
    /// Vanilla `firstTick`: true until the first base tick has run.
    pub first_tick: AtomicBool,
    pub synched_data: synched_entity_data::SynchedEntityData,
    /// Multiplies movement for one tick before being reset
    pub movement_multiplier: AtomicCell<Vector3<f64>>,
    /// Vanilla `pistonDeltas` / `pistonDeltasGameTime`.
    piston_deltas: AtomicCell<PistonDeltas>,
    /// Vanilla `needsSync`: tracker resyncs position and velocity of entities
    pub velocity_dirty: AtomicBool,
    /// Vanilla `requiresPrecisePosition`: forces absolute position syncs instead of delta move packets.
    pub requires_precise_position: AtomicBool,
    /// velocity goes to the own client
    pub sync_velocity: AtomicBool,
    pub(crate) sync_position: AtomicBool,
    /// Unsent entity pushes on a player. Bedrock clients don't predict them, so they stay
    /// pending at full size until `SetActorMotion` can layer them on the last client delta.
    pub push_impulse: AtomicCell<Vector3<f64>>,
    /// Set when an Entity is to be removed but could still be referenced
    pub removed: AtomicBool,
    /// The last sent yaw value (encoded as u8) for change detection
    pub last_sent_yaw: AtomicU8,
    /// The last sent pitch value (encoded as u8) for change detection
    pub last_sent_pitch: AtomicU8,
    /// Delta base of the move packets. Vanilla `ServerEntity.positionCodec`.
    pub last_sent_pos: AtomicCell<Vector3<f64>>,
    /// Cache for the last sent head yaw byte
    pub last_sent_head_yaw: AtomicU8,
    /// Velocity last put on the wire. Vanilla `ServerEntity.lastSentMovement`.
    pub last_sent_velocity: AtomicCell<Vector3<f64>>,
    /// Persistent custom data container for plugins
    pub custom_data: std::sync::Mutex<NbtCompound>,
}

/// Overrides for APIs that operate directly on `Entity` or `LivingEntity`.
/// Implementations own shared state, without a reference back to the entity.
pub(crate) trait EntityBehavior: Send + Sync {
    fn accepts_effects(&self) -> bool {
        true
    }

    /// Called under the scoreboard and riding locks. Do not reacquire them or fire events.
    fn can_ride(&self) -> bool {
        true
    }

    fn position(&self, _entity: &Entity, position: Vector3<f64>) -> Vector3<f64> {
        position
    }

    fn dismount_position(&self, position: Vector3<f64>) -> Vector3<f64> {
        position
    }

    fn height_scale(&self) -> f32 {
        1.0
    }

    fn bounding_box(&self, _entity: &Entity, _position: Vector3<f64>) -> Option<BoundingBox> {
        None
    }

    fn on_position_changed(&self, _entity: &Entity, _old: BlockPos) {}

    fn sanitize_scale(&self, scale: f32) -> f32 {
        scale
    }

    fn renders_fire(&self) -> bool {
        true
    }

    fn affected_by_blocks_without_physics(&self) -> bool {
        false
    }
}

// Crossbeam needs eight-byte alignment to load both coordinates in one
// atomic operation. A pair of i32 coordinates normally has four-byte alignment.
#[derive(Clone, Copy)]
#[repr(align(8))]
struct AlignedChunkPos(Vector2<i32>);

/// Keeps the entity's chunk coordinates together when it crosses a region boundary.
pub struct EntityChunkPos(AtomicCell<AlignedChunkPos>);

impl EntityChunkPos {
    const fn new(pos: Vector2<i32>) -> Self {
        Self(AtomicCell::new(AlignedChunkPos(pos)))
    }

    #[must_use]
    pub fn load(&self) -> Vector2<i32> {
        self.0.load().0
    }

    pub fn store(&self, pos: Vector2<i32>) {
        self.0.store(AlignedChunkPos(pos));
    }
}

/// Entity motion, including vanilla shulkers' no-op `setDeltaMovement`.
pub struct EntityVelocity {
    value: AtomicCell<Vector3<f64>>,
    movable: bool,
}

impl EntityVelocity {
    #[must_use]
    pub fn load(&self) -> Vector3<f64> {
        self.value.load()
    }

    pub fn store(&self, value: Vector3<f64>) {
        if self.movable {
            self.value.store(value);
        }
    }
}

/// Entity bounds that keep the world's spatial queries current when written.
pub struct EntityBoundingBox {
    value: AtomicCell<BoundingBox>,
    index: std::sync::RwLock<std::sync::Weak<crate::world::EntityIndex>>,
    is_player: bool,
    entity_id: i32,
}

impl EntityBoundingBox {
    fn new(world: &World, entity_id: i32, entity_type: &EntityType, bounds: BoundingBox) -> Self {
        Self {
            value: AtomicCell::new(bounds),
            index: std::sync::RwLock::new(Arc::downgrade(&world.entity_index)),
            is_player: entity_type == &EntityType::PLAYER,
            entity_id,
        }
    }

    /// Returns the current bounds.
    #[must_use]
    pub fn load(&self) -> BoundingBox {
        self.value.load()
    }

    /// Publishes bounds and their spatial index membership together.
    pub fn store(&self, bounds: BoundingBox) {
        let index = self
            .index
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = index.upgrade() {
            self.store_in(&index, bounds);
        } else {
            self.value.store(bounds);
        }
    }

    fn store_in(&self, index: &crate::world::EntityIndex, bounds: BoundingBox) {
        if self.is_player {
            index.set_player_bounds(self.entity_id, &self.value, bounds);
        } else {
            index.set_bounds(self.entity_id, &self.value, bounds);
        }
    }

    fn set_index(&self, index: &Arc<crate::world::EntityIndex>) {
        let mut owner = self
            .index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *owner = Arc::downgrade(index);
        self.store_in(index, self.value.load());
    }
}

/// Result of projecting movement before committing position or contact state.
pub(crate) struct Collision {
    /// Movement allowed by the collision shapes.
    pub movement: Vector3<f64>,
    /// Block landed on.
    pub supporting: Option<BlockPos>,
    /// A collision stopped X or Z.
    pub horizontal: bool,
    /// A collision stopped Y.
    pub vertical: bool,
}

impl Collision {
    const fn free(movement: Vector3<f64>) -> Self {
        Self {
            movement,
            supporting: None,
            horizontal: false,
            vertical: false,
        }
    }
}

struct BedrockMetadataRecipient {
    player: Arc<Player>,
    pairing: Option<(Arc<TrackedEntity>, ViewerSession)>,
}

impl Entity {
    #[must_use]
    pub fn get_server(&self) -> Option<std::sync::Arc<Server>> {
        self.world.load().server.upgrade()
    }

    #[must_use]
    pub fn resolve_dynamic_raw_id(
        &self,
        registry: &str,
        name: &str,
        static_fallback: impl FnOnce(&str) -> Option<u32>,
    ) -> Option<u32> {
        self.get_server()
            .and_then(|s| {
                s.datapack_manager
                    .get_dynamic_registry_raw_id(registry, name)
            })
            .or_else(|| static_fallback(name))
    }

    #[must_use]
    pub fn resolve_dynamic_entry_id(
        &self,
        registry: &str,
        raw_id: u32,
        static_fallback: impl FnOnce(u32) -> String,
    ) -> String {
        self.get_server()
            .and_then(|s| {
                s.datapack_manager
                    .get_dynamic_registry_entry_id(registry, raw_id)
            })
            .unwrap_or_else(|| static_fallback(raw_id))
    }

    pub fn new(
        world: Arc<World>,
        position: Vector3<f64>,
        entity_type: &'static EntityType,
    ) -> Self {
        Self::from_uuid(Uuid::new_v4(), world, position, entity_type)
    }

    pub(crate) fn parent_entity(&self) -> Option<Arc<dyn EntityBase>> {
        let parent = self.part_of?;
        self.world.load().get_entity_by_id(parent)
    }

    pub fn reserve_ids(count: i32) -> i32 {
        CURRENT_ID.fetch_add(count, Relaxed)
    }

    pub fn from_uuid(
        entity_uuid: uuid::Uuid,
        world: Arc<World>,
        position: Vector3<f64>,
        entity_type: &'static EntityType,
    ) -> Self {
        Self::from_uuid_with_id(
            Self::reserve_ids(r#type::entity_id_count(entity_type)),
            entity_uuid,
            world,
            position,
            entity_type,
        )
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one line per field of the struct literal"
    )]
    pub fn from_uuid_with_id(
        entity_id: i32,
        entity_uuid: uuid::Uuid,
        world: Arc<World>,
        position: Vector3<f64>,
        entity_type: &'static EntityType,
    ) -> Self {
        let floor_x = position.x.floor() as i32;
        let floor_y = position.y.floor() as i32;
        let floor_z = position.z.floor() as i32;

        let bounding_box_size = Self::type_dimensions(entity_type);

        let current_biome = world
            .level
            .get_biome(&BlockPos::new(floor_x, floor_y, floor_z));

        let bounding_box = EntityBoundingBox::new(
            &world,
            entity_id,
            entity_type,
            Self::make_bounding_box(entity_type, position, &bounding_box_size),
        );

        Self {
            entity_id,
            teleport_revision: AtomicU64::new(0),
            part_of: None,
            entity_uuid,
            entity_type,
            on_ground: AtomicBool::new(false),
            touching_water: AtomicBool::new(false),
            water_height: AtomicCell::new(0.0),
            touching_lava: AtomicBool::new(false),
            lava_height: AtomicCell::new(0.0),
            horizontal_collision: AtomicBool::new(false),
            vertical_collision: AtomicBool::new(false),
            vertical_collision_below: AtomicBool::new(false),
            vehicle_movements: (entity_type.boat.is_some()
                || entity_type.has_built_in_tag(&tag::EntityType::C_MINECARTS))
            .then(std::sync::Mutex::default),
            pos: AtomicCell::new(position),
            last_pos: AtomicCell::new(position),
            movement: AtomicCell::new(Vector3::default()),
            block_pos: AtomicCell::new(BlockPos(Vector3::new(floor_x, floor_y, floor_z))),
            supporting_block_pos: AtomicCell::new(None),
            on_ground_no_blocks: AtomicBool::new(false),
            chunk_pos: EntityChunkPos::new(Vector2::new(
                get_section_cord(floor_x),
                get_section_cord(floor_z),
            )),
            sneaking: AtomicBool::new(false),
            swimming: AtomicBool::new(false),
            invisible: AtomicBool::new(false),
            glowing: AtomicBool::new(false),
            has_glowing_tag: AtomicBool::new(false),
            glowing_from_effect: AtomicBool::new(false),
            world: ArcSwap::new(world),
            sprinting: AtomicBool::new(false),
            fall_flying: AtomicBool::new(false),
            yaw: AtomicCell::new(0.0),
            head_yaw: AtomicCell::new(0.0),
            body_yaw: AtomicCell::new(0.0),
            pitch: AtomicCell::new(0.0),
            velocity: EntityVelocity {
                value: AtomicCell::new(Vector3::default()),
                movable: true,
            },
            pose: AtomicCell::new(EntityPose::Standing),
            bounding_box,
            entity_dimension: AtomicCell::new(bounding_box_size),
            default_dimensions: AtomicCell::new(None),
            behavior: None,
            scale: AtomicCell::new(1.0),
            invulnerable: AtomicBool::new(false),
            damage_immunities: std::sync::Mutex::new(Vec::new()),
            data: AtomicI32::new(0),
            flags: std::sync::atomic::AtomicI8::new(0),
            bedrock_flags: std::sync::atomic::AtomicI64::new(0),
            bedrock_flags_two: std::sync::atomic::AtomicI64::new(0),
            bedrock_metadata_enqueue: std::sync::Mutex::new(()),
            bedrock_flags_dirty: AtomicBool::new(false),
            leash_dirty: AtomicBool::new(false),
            publishing_leash: AtomicBool::new(false),
            fire_immune: AtomicBool::new(false),
            fire_ticks: AtomicI32::new(-1),
            has_visual_fire: AtomicBool::new(false),
            frozen_ticks: AtomicI32::new(0),
            is_in_powder_snow: AtomicBool::new(false),
            was_in_powder_snow: AtomicBool::new(false),
            removal_reason: AtomicCell::new(None),
            passengers: std::sync::Mutex::new(Vec::new()),
            tracking_pairing_lock: std::sync::Mutex::new(()),
            vehicle: std::sync::Mutex::new(None),
            transfer_pins: AtomicU32::new(0),
            transferring_riders: AtomicBool::new(false),
            riding_revision: std::sync::atomic::AtomicU64::new(0),
            dispatching_exit: AtomicBool::new(false),
            riding: AtomicBool::new(false),
            leashed_to: std::sync::Mutex::new(None),
            saved_leash_holder: std::sync::Mutex::new(None),
            delayed_leash: std::sync::Mutex::new(None),
            leash_angular_momentum: AtomicCell::new(0.0),
            leash_release_cancelled: AtomicBool::new(false),

            riding_cooldown: AtomicI32::new(0),
            fall_distance: AtomicCell::new(0.0),
            move_dist: AtomicCell::new(0.0),
            fly_dist: AtomicCell::new(0.0),
            next_step: AtomicCell::new(1.0),
            crystal_sound_intensity: AtomicCell::new(0.0),
            last_crystal_sound_play_tick: AtomicI32::new(0),
            age: AtomicI32::new(0),
            tick_count: AtomicI32::new(0),
            current_biome: ArcSwap::new(Arc::new(current_biome)),
            last_biome_update_pos: AtomicCell::new(BlockPos::new(floor_x, floor_y, floor_z)),
            portal_cooldown: AtomicU32::new(0),
            portal_epoch: std::sync::atomic::AtomicU64::new(0),
            portal_manager: std::sync::Mutex::new(None),
            custom_name: ArcSwap::new(Arc::new(None)),
            custom_name_visible: AtomicBool::new(false),
            blocks_building: false,
            silent: AtomicBool::new(false),
            air_supply: AtomicI32::new(breath::MAX_AIR),
            has_no_gravity: AtomicBool::new(false),
            scoreboard_tags: std::sync::Mutex::new(HashSet::new()),
            no_physics: AtomicBool::new(false),
            first_tick: AtomicBool::new(true),
            synched_data: synched_entity_data::SynchedEntityData::new(),
            movement_multiplier: AtomicCell::new(Vector3::default()),
            piston_deltas: AtomicCell::new(PistonDeltas::default()),
            velocity_dirty: AtomicBool::new(true),
            requires_precise_position: AtomicBool::new(false),
            sync_velocity: AtomicBool::new(false),
            sync_position: AtomicBool::new(false),
            push_impulse: AtomicCell::new(Vector3::default()),
            removed: AtomicBool::new(false),
            last_sent_yaw: AtomicU8::new(0),
            last_sent_pitch: AtomicU8::new(0),
            last_sent_head_yaw: AtomicU8::new(0),
            last_sent_pos: AtomicCell::new(position),
            last_sent_velocity: AtomicCell::new(Vector3::default()),
            custom_data: std::sync::Mutex::new(NbtCompound::new()),
        }
    }

    pub fn add_velocity(&self, velocity: Vector3<f64>) {
        self.set_velocity(self.velocity.load() + velocity);
    }

    pub fn set_velocity(&self, velocity: Vector3<f64>) {
        self.velocity.store(velocity);
        self.send_velocity();
    }

    /// Updates the world reference for this entity.
    /// Called when the entity changes dimensions (e.g., through a nether portal).
    pub fn set_world(&self, world: Arc<World>) {
        let block_pos = self.block_pos.load();
        let biome = world.level.get_biome(&block_pos);
        self.current_biome.store(Arc::new(biome));
        self.last_biome_update_pos.store(block_pos);
        self.bounding_box.set_index(&world.entity_index);
        let previous = self.world.swap(world);
        let current = self.world.load();
        if previous.uuid != current.uuid {
            previous.detach_region_member(self.region_member());
        }
        self.update_region_membership(&current, None);
    }

    fn update_region_membership(&self, world: &World, new_bounds: Option<BoundingBox>) {
        // Bounds stores take a read lock from the transfer check through
        // publication. A move must see the complete update or precede it.
        let index = self
            .bounding_box
            .index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.as_ptr() == Arc::as_ptr(&world.entity_index) {
            world
                .regions()
                .move_member_with_bounds(self.region_member(), || {
                    (
                        self.chunk_pos.load(),
                        Some(new_bounds.unwrap_or_else(|| self.bounding_box.load())),
                    )
                });
            // A query at the destination must be able to find the source region
            // as soon as the spatial index exposes the new bounds.
            if let Some(bounds) = new_bounds {
                self.bounding_box.store_in(&world.entity_index, bounds);
            }
        }
    }

    pub(crate) fn teleport_revision(&self) -> u64 {
        self.teleport_revision.load(Ordering::Acquire)
    }

    fn claim_teleport(&self, expected: u64) -> Option<u64> {
        let request = expected.wrapping_add(1);
        self.teleport_revision
            .compare_exchange(expected, request, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(request)
    }

    // Ordinary movement does not supersede a requested teleport.
    pub(crate) fn invalidate_pending_teleports(&self) -> u64 {
        self.teleport_revision
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    pub fn region_member(&self) -> pumpkin_world::region::RegionMember {
        if self.entity_type == &EntityType::PLAYER {
            pumpkin_world::region::RegionMember::Player(self.entity_id)
        } else {
            pumpkin_world::region::RegionMember::Entity(self.entity_id)
        }
    }

    fn init_bedrock_flags(&self) {
        if self.bedrock_flags.load(Ordering::Relaxed) == 0 {
            self.bedrock_flags.fetch_or(
                (1i64 << entity_data_flag::HAS_GRAVITY)
                    | (1i64 << entity_data_flag::CLIMB)
                    | (1i64 << entity_data_flag::HAS_COLLISION)
                    | (1i64 << entity_data_flag::BREATHING),
                Ordering::Relaxed,
            );
        }
    }

    fn bedrock_flag_word(&self) -> i64 {
        self.init_bedrock_flags();
        self.with_derived_flags(self.bedrock_flags.load(Relaxed))
    }

    fn with_derived_flags(&self, mut flags: i64) -> i64 {
        if self.age.load(Relaxed) < 0 {
            flags |= 1i64 << entity_data_flag::BABY;
        }
        if self.silent.load(Relaxed) {
            flags |= 1i64 << entity_data_flag::SILENT;
        }
        if self.has_no_gravity.load(Relaxed) {
            flags &= !(1i64 << entity_data_flag::HAS_GRAVITY);
        }
        if self.custom_name.load().is_some() && self.custom_name_visible.load(Relaxed) {
            flags |= (1i64 << entity_data_flag::SHOW_NAME)
                | (1i64 << entity_data_flag::ALWAYS_SHOW_NAME);
        }
        flags
    }

    pub(crate) const fn bedrock_yaw_offset(&self) -> f32 {
        if self.entity_type.boat.is_some() {
            vehicle::boat::BEDROCK_BOAT_YAW_OFFSET
        } else {
            0.0
        }
    }

    pub fn bedrock_metadata(&self) -> SyncedActorDataList {
        let mut metadata = SyncedActorDataList::new();
        let dimension = self.entity_dimension.load();
        metadata.set(
            entity_data_key::WIDTH,
            MetadataValue::Float(dimension.width),
        );
        metadata.set(
            entity_data_key::HEIGHT,
            MetadataValue::Float(dimension.height),
        );
        let is_baby = self.age.load(Relaxed) < 0;
        metadata.set(
            entity_data_key::SCALE,
            MetadataValue::Float(if is_baby { 0.5 } else { 1.0 }),
        );
        metadata.set(
            entity_data_key::FLAGS,
            MetadataValue::Int64(self.bedrock_flag_word()),
        );
        metadata.set(
            entity_data_key::FLAGS_TWO,
            MetadataValue::Int64(self.bedrock_flags_two.load(Ordering::Relaxed)),
        );
        if self.has_vehicle() {
            metadata.set_flag(entity_data_key::FLAGS, entity_data_flag::RIDING as u8, true);
        }
        if let Ok(leash_guard) = self.leashed_to.try_lock()
            && let Some(holder) = leash_guard.as_ref().and_then(Weak::upgrade)
        {
            metadata.set(
                entity_data_key::LEASH_HOLDER,
                MetadataValue::Int64(i64::from(holder.get_entity().entity_id)),
            );
            metadata.set_flag(
                entity_data_key::FLAGS,
                entity_data_flag::LEASHED as u8,
                true,
            );
        }

        if let Some(name) = &**self.custom_name.load() {
            metadata.set(
                entity_data_key::NAME,
                MetadataValue::String(name.clone().get_text()),
            );
        }

        metadata
    }

    #[must_use]
    pub fn bedrock_actor_links(&self) -> Vec<pumpkin_protocol::bedrock::client::common::ActorLink> {
        let Ok(passengers) = self.passengers.try_lock() else {
            return Vec::new();
        };
        passengers
            .iter()
            .enumerate()
            .map(
                |(idx, p)| pumpkin_protocol::bedrock::client::common::ActorLink {
                    ridden_unique_id: VarLong(i64::from(self.entity_id)),
                    rider_unique_id: VarLong(i64::from(p.get_entity().entity_id)),
                    link_type: if idx == 0 { 1 } else { 2 },
                    immediate: true,
                    rider_initiated: false,
                    vehicle_angular_velocity: 0.0,
                },
            )
            .collect()
    }

    /// One block of walking past the current distance.
    #[must_use]
    pub fn default_next_step(&self) -> f32 {
        (self.move_dist.load() as i32 + 1) as f32
    }

    /// The type's baby size for babies, its adult size otherwise.
    #[must_use]
    pub fn age_dimensions(entity_type: &EntityType, baby: bool) -> EntityDimensions {
        entity_type
            .baby_dimensions
            .filter(|_| baby)
            .unwrap_or_else(|| Self::type_dimensions(entity_type))
    }

    /// The type's default size, vanilla `EntityType.getDimensions`.
    #[must_use]
    pub const fn type_dimensions(entity_type: &EntityType) -> EntityDimensions {
        EntityDimensions {
            width: entity_type.dimension[0],
            height: entity_type.dimension[1],
            eye_height: entity_type.eye_height,
        }
    }

    /// Vanilla `makeBoundingBox`: wind charges sit 0.15 below their position.
    #[must_use]
    pub fn make_bounding_box(
        entity_type: &EntityType,
        position: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> BoundingBox {
        let offset = if entity_type == &EntityType::WIND_CHARGE
            || entity_type == &EntityType::BREEZE_WIND_CHARGE
        {
            f64::from(0.15f32)
        } else {
            0.0
        };
        BoundingBox::new_from_pos(position.x, position.y - offset, position.z, dimensions)
    }

    /// Sets the entity's growth age. Negative values indicate that the entity is a baby.
    pub fn set_age(&self, age: i32) {
        let old_age = self.age.swap(age, Relaxed);
        if (old_age < 0) != (age < 0) {
            self.refresh_dimensions();
        }
    }

    /// Adds a scoreboard tag to this entity.
    ///
    /// Returns `false` if the entity already has the tag or already carries
    /// [`MAX_SCOREBOARD_TAGS`] tags.
    pub fn add_scoreboard_tag(&self, tag: &str) -> bool {
        let mut tags = self
            .scoreboard_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tags.len() < MAX_SCOREBOARD_TAGS && tags.insert(tag.to_owned())
    }

    /// Removes a scoreboard tag from this entity.
    ///
    /// Returns `false` if the entity did not have the tag.
    pub fn remove_scoreboard_tag(&self, tag: &str) -> bool {
        self.scoreboard_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(tag)
    }

    /// Sets a custom name for the entity, typically used with nametags
    pub fn set_custom_name(&self, name: TextComponent) {
        self.custom_name.store(Arc::new(Some(name.clone())));
        let mut bedrock_meta = SyncedActorDataList::new();
        bedrock_meta.set(
            entity_data_key::NAME,
            MetadataValue::String(name.clone().get_text()),
        );
        let visible = self.custom_name_visible.load(Ordering::Relaxed);
        bedrock_meta.set_flag(
            entity_data_key::FLAGS,
            entity_data_flag::SHOW_NAME as u8,
            visible,
        );
        bedrock_meta.set_flag(
            entity_data_key::FLAGS,
            entity_data_flag::ALWAYS_SHOW_NAME as u8,
            visible,
        );
        self.set_synced_data(tracked_data::entity::DATA_CUSTOM_NAME, Some(name));
        self.send_bedrock_actor_data(&bedrock_meta);
    }

    pub fn clear_custom_name(&self) {
        if self.custom_name.load().is_none() {
            return;
        }
        self.custom_name.store(Arc::new(None));
        let mut bedrock_meta = SyncedActorDataList::new();
        bedrock_meta.set(entity_data_key::NAME, MetadataValue::String(String::new()));
        self.set_synced_data(
            tracked_data::entity::DATA_CUSTOM_NAME,
            None::<TextComponent>,
        );
        self.send_bedrock_actor_data(&bedrock_meta);
    }

    pub fn set_custom_name_visible(&self, visible: bool) {
        self.custom_name_visible.store(visible, Ordering::Relaxed);
        let mut bedrock_meta = SyncedActorDataList::new();
        if let Some(name) = &**self.custom_name.load() {
            bedrock_meta.set(
                entity_data_key::NAME,
                MetadataValue::String(name.clone().get_text()),
            );
        }
        bedrock_meta.set_flag(
            entity_data_key::FLAGS,
            entity_data_flag::SHOW_NAME as u8,
            visible,
        );
        bedrock_meta.set_flag(
            entity_data_key::FLAGS,
            entity_data_flag::ALWAYS_SHOW_NAME as u8,
            visible,
        );
        self.set_synced_data(tracked_data::entity::DATA_CUSTOM_NAME_VISIBLE, visible);
        self.send_bedrock_actor_data(&bedrock_meta);
    }

    pub fn set_air_supply(&self, mut air: i32) {
        if air == self.air_supply.load(Relaxed) {
            return;
        }
        if let Some(server) = self.world.load().server.upgrade() {
            let mut event =
                crate::plugin::api::events::entity::entity_air_change::EntityAirChangeEvent::new(
                    self.entity_id,
                    air,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
            air = event.amount;
        }
        self.air_supply.store(air, Relaxed);
        self.set_synced_data(tracked_data::entity::DATA_AIR_SUPPLY_ID, VarInt(air));
    }

    pub fn is_silent(&self) -> bool {
        self.silent.load(Ordering::Relaxed)
    }

    pub fn set_silent(&self, silent: bool) {
        self.silent.store(silent, Ordering::Relaxed);
        self.set_synced_data(tracked_data::entity::DATA_SILENT, silent);
    }

    pub fn has_no_gravity(&self) -> bool {
        self.has_no_gravity.load(Ordering::Relaxed)
    }

    pub fn set_has_no_gravity(&self, no_gravity: bool) {
        self.has_no_gravity.store(no_gravity, Ordering::Relaxed);
        self.set_synced_data(tracked_data::entity::DATA_NO_GRAVITY, no_gravity);
    }

    /// Vanilla `hurtMarked` path: immediate, to watchers and self. A player's goes through
    /// `PlayerVelocityEvent`.
    pub fn send_velocity(&self) {
        if self.entity_type == &EntityType::PLAYER
            && let Some(player) = self.world.load().get_player_by_id(self.entity_id)
        {
            player.send_hurt_velocity();
            return;
        }
        self.send_velocity_to_watchers();
    }

    /// watchers only: Own client predicts its pushes.
    pub fn send_velocity_to_watchers(&self) {
        let velocity = self.velocity.load();
        self.last_sent_velocity.store(velocity);
        let world = self.world.load();
        let java = CEntityVelocity::new(self.entity_id.into(), velocity);
        if self.entity_type.boat.is_some() {
            let motion_epoch = self.vehicle_motion_epoch();
            world.send_to_tracking_players(self, &java);
            if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id) {
                tracked.send_explicit_bedrock_motion(&world, velocity, motion_epoch);
            }
            return;
        }
        world.send_to_tracking_players_editioned(
            self,
            &java,
            &CSetActorMotion {
                target_runtime_id: VarULong(self.entity_id as u64),
                motion: velocity.to_f32_lossy(),
                tick: VarULong(0),
            },
        );
    }

    /// Vanilla `sendChanges`: motion moved by more than 1e-7 since the last send, or just stopped.
    #[must_use]
    pub fn velocity_changed_since_sent(&self) -> bool {
        let velocity = self.velocity.load();
        let diff = (velocity - self.last_sent_velocity.load()).length_squared();
        diff > 1.0e-7 || (diff > 0.0 && velocity.length_squared() == 0.0)
    }

    /// next fuse velocity send includes self
    pub fn mark_hurt(&self) {
        self.sync_velocity.store(true, Ordering::SeqCst);
    }

    /// Vanilla `LivingEntity.getDimensions`: the pose size from data, else the scaled default.
    #[must_use]
    pub fn get_dimensions(&self, pose: EntityPose) -> EntityDimensions {
        let baby = self.age.load(Relaxed) < 0;
        if let Some(pose_dimensions) = self.entity_type.pose_dimensions(pose, baby) {
            // Vanilla `SLEEPING_DIMENSIONS` is fixed, so it ignores the scale
            if pose == EntityPose::Sleeping {
                return pose_dimensions.dimensions;
            }
            return pose_dimensions.dimensions.scale(self.scale.load());
        }
        let default = self
            .default_dimensions
            .load()
            .unwrap_or_else(|| Self::age_dimensions(self.entity_type, baby));
        // Vanilla `Warden.getDefaultDimensions`: fixed 1 high while in the ground, unscaled
        if self.entity_type == &EntityType::WARDEN
            && matches!(pose, EntityPose::Digging | EntityPose::Emerging)
        {
            return EntityDimensions::new(default.width, 1.0, 0.85);
        }
        let mut dimensions = default.scale(self.scale.load());
        if let Some(behavior) = &self.behavior {
            let height_scale = behavior.height_scale();
            dimensions.height *= height_scale;
            dimensions.eye_height *= height_scale;
        }
        dimensions
    }

    /// Vanilla `getEyeHeight`: of the current size, which follows the pose
    pub fn get_eye_height(&self) -> f64 {
        f64::from(self.entity_dimension.load().eye_height)
    }

    fn current_bounding_box(
        &self,
        position: Vector3<f64>,
        dimensions: &EntityDimensions,
    ) -> BoundingBox {
        self.behavior
            .as_ref()
            .and_then(|behavior| behavior.bounding_box(self, position))
            .unwrap_or_else(|| Self::make_bounding_box(self.entity_type, position, dimensions))
    }

    fn dismount_candidate(
        &self,
        position: Vector3<f64>,
        pose: EntityPose,
    ) -> (Vector3<f64>, BoundingBox) {
        let dimensions = self.get_dimensions(pose);
        let position = self
            .behavior
            .as_ref()
            .map_or(position, |behavior| behavior.dismount_position(position));
        let bounds = self
            .behavior
            .as_ref()
            .and_then(|behavior| behavior.bounding_box(self, position))
            .unwrap_or_else(|| {
                BoundingBox::new_from_pos(position.x, position.y, position.z, &dimensions)
            });
        (position, bounds)
    }

    /// Updates the entity's position, block position, and chunk position.
    ///
    /// This function calculates the new position, block position, and chunk position based on the provided coordinates. If any of these values change, the corresponding fields are updated.
    pub fn set_pos(&self, new_position: Vector3<f64>) {
        let new_position = self.behavior.as_ref().map_or(new_position, |behavior| {
            behavior.position(self, new_position)
        });
        if let Some(apply) = self.prepare_position(new_position, false) {
            let old = apply();
            if let Some(behavior) = &self.behavior {
                behavior.on_position_changed(self, old);
            }
        }
    }

    // Resolve entity hooks and chunk reads before a seat commit takes the list lock.
    fn prepare_position(
        &self,
        new_position: Vector3<f64>,
        deferred: bool,
    ) -> Option<impl FnOnce() -> BlockPos + '_> {
        self.prepare_position_from(self.pos.load(), new_position, deferred)
    }

    fn prepare_position_from(
        &self,
        before: Vector3<f64>,
        new_position: Vector3<f64>,
        deferred: bool,
    ) -> Option<impl FnOnce() -> BlockPos + '_> {
        if before == new_position {
            return None;
        }
        let bounds = self.current_bounding_box(new_position, &self.entity_dimension.load());
        let block = BlockPos::floored_v(new_position);
        // A deferred seat write can cross a block boundary before it commits.
        // Resolve its target directly, outside the passenger lock. Immediate movement
        // only needs a biome lookup when the block actually changes.
        let target_biome = move || self.world.load().level.get_biome(&block);
        let prepared = deferred.then(target_biome);
        Some(move || {
            let old = self.block_pos.load();
            self.pos.store(new_position);
            if block != old {
                self.block_pos.store(block);
                self.current_biome
                    .store(Arc::new(prepared.unwrap_or_else(target_biome)));
                self.last_biome_update_pos.store(block);
                let chunk = block.chunk_position();
                if chunk != self.chunk_pos.load() {
                    self.chunk_pos.store(chunk);
                    self.update_region_membership(&self.world.load(), Some(bounds));
                    return old;
                }
            }
            self.bounding_box.store(bounds);
            old
        })
    }

    /// Returns entity rotation as vector
    pub fn rotation(&self) -> Vector3<f32> {
        let pitch_rad = self.pitch.load().to_radians();
        let yaw_rad = -self.yaw.load().to_radians();

        let cos_yaw = yaw_rad.cos();
        let sin_yaw = yaw_rad.sin();
        let cos_pitch = pitch_rad.cos();
        let sin_pitch = pitch_rad.sin();

        Vector3::new(sin_yaw * cos_pitch, -sin_pitch, cos_yaw * cos_pitch)
    }

    /// Changes this entity's pitch and yaw to look at target
    pub fn look_at(&self, target: Vector3<f64>) {
        let position = self.pos.load();
        let delta = target.sub(&position);
        let root = delta.x.hypot(delta.z);
        let pitch = wrap_degrees((-delta.y.atan2(root) as f32).to_degrees());
        let yaw = wrap_degrees((delta.z.atan2(delta.x) as f32).to_degrees() - 90.0);
        self.pitch.store(pitch);
        self.yaw.store(yaw);
    }

    fn default_portal_cooldown(&self) -> u32 {
        // Entity.getDimensionChangingDelay uses the first passenger's delay for a player.
        if self.entity_type == &EntityType::PLAYER
            || self
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .is_some_and(|passenger| passenger.get_player().is_some())
        {
            10
        } else {
            300
        }
    }

    #[must_use]
    pub fn root_vehicle_id(&self) -> i32 {
        if let Some(parent) = self.parent_entity() {
            return parent.root_vehicle_id();
        }
        self.get_root_vehicle()
            .map_or(self.entity_id, |root| root.get_entity().entity_id)
    }

    /// Returns the block position of the block the (non-player) entity is standing on, if any.
    pub fn get_supporting_block_pos(&self) -> Option<BlockPos> {
        // Check if the entity is on the ground
        if !self.on_ground.load(Ordering::Relaxed) {
            return None;
        }

        self.supporting_block_pos.load()
    }

    /// Commit the same projection used to validate client vehicle proposals.
    pub(crate) fn adjust_movement_for_collisions(
        &self,
        movement: Vector3<f64>,
        caller: &dyn EntityBase,
    ) -> Vector3<f64> {
        let collision = self.project_movement(movement, caller);
        // Horizontal piston and shulker pushes keep the controlling client's ground and support.
        self.apply_collision(movement, &collision, !caller.is_client_authoritative());
        collision.movement
    }

    /// Client-controlled Java vehicles keep vertical flags on horizontal-only proposals.
    pub(crate) fn apply_client_vehicle_collision(
        &self,
        requested: Vector3<f64>,
        collision: &Collision,
    ) {
        self.apply_collision(requested, collision, false);
    }

    fn apply_collision(&self, requested: Vector3<f64>, collision: &Collision, authoritative: bool) {
        self.horizontal_collision
            .store(collision.horizontal, Relaxed);
        if self.no_physics.load(Relaxed) {
            self.vertical_collision.store(false, Relaxed);
            self.vertical_collision_below.store(false, Relaxed);
        } else if requested.y != 0.0 || authoritative {
            let on_ground = collision.vertical && requested.y < 0.0;
            self.vertical_collision.store(collision.vertical, Relaxed);
            self.vertical_collision_below.store(on_ground, Relaxed);
            self.on_ground.store(on_ground, Relaxed);
            self.supporting_block_pos.store(collision.supporting);
        }
    }

    pub(crate) fn set_vehicle_packet_ground(
        &self,
        caller: &dyn EntityBase,
        on_ground: bool,
        movement: Vector3<f64>,
    ) {
        self.on_ground.store(on_ground, Relaxed);
        let supporting = on_ground.then(|| {
            let bounds = self.bounding_box.load();
            let range =
                Self::support_test_area(&bounds).expand_towards(-movement.x, 0.0, -movement.z);
            let (colliders, block_positions) =
                self.world.load().get_block_collisions(range, caller);
            let from = self.pos.load() - movement;
            Self::supporting_block_after(
                &colliders,
                &block_positions,
                &bounds.shift(movement * -1.0),
                movement,
                from,
            )
        });
        self.supporting_block_pos.store(supporting.flatten());
    }

    pub(crate) fn record_vehicle_movement(
        &self,
        from: Vector3<f64>,
        movement: Vector3<f64>,
        requested: Vector3<f64>,
    ) -> bool {
        self.vehicle_movements.as_ref().is_none_or(|history| {
            history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record(from, movement, requested)
        })
    }

    fn clear_vehicle_movement(&self) {
        if let Some(history) = &self.vehicle_movements {
            let mut history = history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            history.pending.clear();
        }
    }

    pub(crate) fn vehicle_motion_epoch(&self) -> u64 {
        self.vehicle_movements.as_ref().map_or(0, |history| {
            history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .teleport_revision
        })
    }

    pub(crate) fn lock_vehicle_motion_if_current(&self, epoch: u64) -> Option<impl Sized + '_> {
        self.vehicle_movements.as_ref().map_or_else(
            || (epoch == 0).then_some(None),
            |history| {
                let history = history
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (history.teleport_revision == epoch).then_some(Some(history))
            },
        )
    }

    pub(crate) fn vehicle_block_effect_reach(&self) -> f64 {
        self.vehicle_movements.as_ref().map_or(0.0, |history| {
            let history = history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current = self.pos.load();
            history.pending.iter().fold(0.0f64, |reach, movement| {
                reach
                    .max((movement.from - current).length())
                    .max((movement.to - current).length())
            })
        })
    }

    pub(crate) fn discard_last_vehicle_movement(&self) {
        if let Some(history) = &self.vehicle_movements {
            history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pending
                .pop_back();
        }
    }

    /// Project the full move, including a living entity's step-up, without writing state.
    #[expect(clippy::float_cmp)]
    pub(crate) fn project_movement(
        &self,
        movement: Vector3<f64>,
        caller: &dyn EntityBase,
    ) -> Collision {
        if movement.length_squared() == 0.0 || self.no_physics.load(Relaxed) {
            return Collision::free(movement);
        }
        let was_on_ground = self.on_ground.load(Ordering::SeqCst);
        let bounding_box = self.bounding_box.load();
        let max_up_step = Self::max_up_step(caller);
        let obstacles = self.movement_obstacles(
            bounding_box
                .stretch(movement)
                .expand_towards(0.0, f64::from(max_up_step), 0.0),
            caller,
        );
        let collision = self.collide_with_obstacles(movement, caller, &obstacles);
        let movement_step = collision.movement;

        let horizontal_collision = movement.x != movement_step.x || movement.z != movement_step.z;
        let on_ground_after_collision = movement.y != movement_step.y && movement.y < 0.0;
        if max_up_step <= 0.0
            || !(on_ground_after_collision || was_on_ground)
            || !horizontal_collision
        {
            return collision;
        }

        let grounded_box = if on_ground_after_collision {
            bounding_box.shift(Vector3::new(0.0, movement_step.y, 0.0))
        } else {
            bounding_box
        };
        let mut step_up_box =
            grounded_box.expand_towards(movement.x, f64::from(max_up_step), movement.z);
        if !on_ground_after_collision {
            step_up_box = step_up_box.expand_towards(0.0, f64::from(-1.0E-5f32), 0.0);
        }
        let (mut colliders, _) = self.world.load().get_block_collisions(step_up_box, caller);
        colliders.extend(obstacles.iter().copied());

        for step_height in Self::candidate_step_up_heights(
            &grounded_box,
            &colliders,
            max_up_step,
            movement_step.y as f32,
        ) {
            let step_from_ground = Self::collide_with_boxes(
                Vector3::new(movement.x, f64::from(step_height), movement.z),
                grounded_box,
                &colliders,
            );
            if step_from_ground.horizontal_length_squared()
                > movement_step.horizontal_length_squared()
            {
                let distance_to_ground = bounding_box.min.y - grounded_box.min.y;
                let stepped = step_from_ground - Vector3::new(0.0, distance_to_ground, 0.0);
                let on_ground = movement.y != stepped.y && movement.y < 0.0;
                // Vanilla checks support after the step, the pre-step support is stale.
                let supporting = on_ground
                    .then(|| {
                        let area = Self::support_test_area(&bounding_box.shift(stepped))
                            .expand_towards(-stepped.x, 0.0, -stepped.z);
                        let (collisions, block_positions) =
                            self.world.load().get_block_collisions(area, caller);
                        Self::supporting_block_after(
                            &collisions,
                            &block_positions,
                            &bounding_box,
                            stepped,
                            self.pos.load(),
                        )
                    })
                    .flatten();
                return Collision {
                    movement: stepped,
                    supporting,
                    horizontal: (movement.x - stepped.x).abs() >= 1.0e-5
                        || (movement.z - stepped.z).abs() >= 1.0e-5,
                    vertical: movement.y != stepped.y,
                };
            }
        }

        collision
    }

    /// Only living entities step up, and a player-ridden mob steps at least one block.
    fn max_up_step(caller: &dyn EntityBase) -> f32 {
        if let Some(mob) = caller.get_mob()
            && let Some(step) = mob.mob_max_up_step()
        {
            return step;
        }
        let Some(living) = caller.get_living_entity() else {
            return 0.0;
        };
        let step_height =
            living.get_attribute_value(&pumpkin_data::attributes::Attributes::STEP_HEIGHT) as f32;
        if caller
            .get_controlling_passenger()
            .is_some_and(|passenger| passenger.get_player().is_some())
        {
            step_height.max(1.0)
        } else {
            step_height
        }
    }

    fn candidate_step_up_heights(
        bounding_box: &BoundingBox,
        colliders: &[BoundingBox],
        max_step_height: f32,
        step_height_to_skip: f32,
    ) -> Vec<f32> {
        let mut candidates: Vec<f32> = Vec::with_capacity(4);
        for collider in colliders {
            for coord in [collider.min.y, collider.max.y] {
                let relative_coord = (coord - bounding_box.min.y) as f32;
                if relative_coord < 0.0 || relative_coord == step_height_to_skip {
                    continue;
                }
                if relative_coord > max_step_height {
                    break;
                }
                if !candidates.contains(&relative_coord) {
                    candidates.push(relative_coord);
                }
            }
        }
        candidates.sort_by(f32::total_cmp);
        candidates
    }

    /// Resolves Y first, then the larger horizontal axis last.
    fn collide_with_boxes(
        movement: Vector3<f64>,
        bounding_box: BoundingBox,
        colliders: &[BoundingBox],
    ) -> Vector3<f64> {
        let mut resolved = Vector3::new(0.0, 0.0, 0.0);
        for axis in axis_step_order(movement) {
            let mut amount = movement.get_axis(axis);
            if amount == 0.0 {
                continue;
            }
            let moved = bounding_box.shift(resolved);
            for collider in colliders {
                amount = Self::collide_axis(&moved, collider, axis, amount);
            }
            resolved.set_axis(axis, amount);
        }
        resolved
    }

    /// How far `moving` can travel along `axis` before it hits `other`.
    fn collide_axis(moving: &BoundingBox, other: &BoundingBox, axis: Axis, amount: f64) -> f64 {
        const EPSILON: f64 = 1.0E-7;
        let overlaps = [Axis::X, Axis::Y, Axis::Z]
            .into_iter()
            .filter(|&other_axis| other_axis != axis)
            .all(|other_axis| {
                moving.max.get_axis(other_axis) - EPSILON > other.min.get_axis(other_axis)
                    && moving.min.get_axis(other_axis) + EPSILON < other.max.get_axis(other_axis)
            });
        if !overlaps {
            return amount;
        }
        if amount > 0.0 && other.min.get_axis(axis) >= moving.max.get_axis(axis) - EPSILON {
            amount.min(other.min.get_axis(axis) - moving.max.get_axis(axis))
        } else if amount < 0.0 && other.max.get_axis(axis) <= moving.min.get_axis(axis) + EPSILON {
            amount.max(other.max.get_axis(axis) - moving.min.get_axis(axis))
        } else {
            amount
        }
    }

    /// Vanilla `collide` without writing state.
    pub(crate) fn collide(&self, movement: Vector3<f64>, caller: &dyn EntityBase) -> Collision {
        let test_area = self.bounding_box.load().stretch(movement);
        let obstacles = self.movement_obstacles(test_area, caller);
        self.collide_with_obstacles(movement, caller, &obstacles)
    }

    fn movement_obstacles(&self, bounds: BoundingBox, caller: &dyn EntityBase) -> Vec<BoundingBox> {
        let world = self.world.load();
        if self.uses_vehicle_collisions() {
            let mut obstacles = Vec::new();
            world.add_vehicle_collision_shapes(caller, bounds, &mut obstacles);
            return obstacles;
        }
        if caller
            .get_controlling_passenger()
            .is_some_and(|passenger| passenger.get_player().is_some())
        {
            return world.vehicle_entity_colliders(caller, bounds).collect();
        }
        world
            .get_all_at_box(&bounds.expand_all(1.0e-7))
            .iter()
            .filter(|entity| {
                let other = entity.get_entity();
                !other.is_removed()
                    && !entity.is_spectator()
                    && !self.is_passenger_of_same_vehicle(other)
                    && entity.is_collidable(Some(caller))
            })
            .map(|entity| entity.get_entity().bounding_box.load())
            .collect()
    }

    #[expect(clippy::float_cmp)]
    fn collide_with_obstacles(
        &self,
        movement: Vector3<f64>,
        caller: &dyn EntityBase,
        obstacles: &[BoundingBox],
    ) -> Collision {
        let bounding_box = self.bounding_box.load();

        let world = self.world.load();
        let swept_box = bounding_box.stretch(movement);
        let (mut collisions, block_positions) = world.get_block_collisions(swept_box, caller);
        // The block indices refer only to the initial span of this list.
        collisions.extend(obstacles.iter().copied());

        if collisions.is_empty() {
            return Collision::free(movement);
        }

        // Vanilla `collideWithShapes`: Y, then the larger horizontal axis, on the already moved box.
        let mut adjusted_movement = Vector3::new(0.0, 0.0, 0.0);
        for axis in axis_step_order(movement) {
            let wanted = movement.get_axis(axis);
            if wanted == 0.0 {
                continue;
            }
            let (allowed, _) =
                bounding_box
                    .shift(adjusted_movement)
                    .collide_along(axis, &collisions, wanted);
            adjusted_movement.set_axis(axis, allowed);
        }

        // Vanilla `Mth.equal`: sideways cuts under 1e-5 are not a collision.
        let horizontal = (movement.x - adjusted_movement.x).abs() >= 1.0e-5
            || (movement.z - adjusted_movement.z).abs() >= 1.0e-5;
        let vertical = adjusted_movement.y != movement.y;

        let supporting = if vertical && movement.y < 0.0 {
            Self::supporting_block_after(
                &collisions,
                &block_positions,
                &bounding_box,
                adjusted_movement,
                self.pos.load(),
            )
        } else {
            None
        };

        Collision {
            movement: adjusted_movement,
            supporting,
            horizontal,
            vertical,
        }
    }

    pub(crate) fn is_boat_or_minecart(&self) -> bool {
        self.entity_type.boat.is_some()
            || self
                .entity_type
                .has_built_in_tag(&tag::EntityType::C_MINECARTS)
    }

    pub(crate) fn uses_vehicle_collisions(&self) -> bool {
        self.is_boat_or_minecart()
    }

    pub(crate) fn uses_horse_jump(&self) -> bool {
        let entity_type = self.entity_type;
        entity_type == &EntityType::HORSE
            || entity_type == &EntityType::DONKEY
            || entity_type == &EntityType::MULE
            || entity_type == &EntityType::SKELETON_HORSE
            || entity_type == &EntityType::ZOMBIE_HORSE
    }

    /// ServerPlayer.checkRidingStatistics measures one displacement per ride tick.
    pub(crate) fn riding_statistic(&self) -> Option<pumpkin_data::statistic::CustomStatistic> {
        use pumpkin_data::statistic::CustomStatistic;
        let entity_type = self.entity_type;
        if entity_type.boat.is_some() {
            return Some(CustomStatistic::BoatOneCm);
        }
        if entity_type.has_built_in_tag(&tag::EntityType::C_MINECARTS) {
            return Some(CustomStatistic::MinecartOneCm);
        }
        if self.uses_horse_jump()
            || entity_type == &EntityType::CAMEL_HUSK
            || entity_type == &EntityType::CAMEL
            || entity_type == &EntityType::LLAMA
            || entity_type == &EntityType::TRADER_LLAMA
        {
            return Some(CustomStatistic::HorseOneCm);
        }
        if entity_type == &EntityType::PIG {
            return Some(CustomStatistic::PigOneCm);
        }
        if entity_type == &EntityType::STRIDER {
            return Some(CustomStatistic::StriderOneCm);
        }
        if entity_type == &EntityType::HAPPY_GHAST {
            return Some(CustomStatistic::HappyGhastOneCm);
        }
        if entity_type == &EntityType::NAUTILUS || entity_type == &EntityType::ZOMBIE_NAUTILUS {
            return Some(CustomStatistic::NautilusOneCm);
        }
        None
    }

    /// Vanilla `checkSupportingBlock`: a thin box under the final position, else under the start X/Z.
    fn supporting_block_after(
        collisions: &[BoundingBox],
        block_positions: &[(usize, BlockPos)],
        start_box: &BoundingBox,
        movement: Vector3<f64>,
        start_pos: Vector3<f64>,
    ) -> Option<BlockPos> {
        let test_area = Self::support_test_area(&start_box.shift(movement));
        let position = start_pos + movement;
        Self::find_supporting_block(collisions, block_positions, &test_area, &position).or_else(
            || {
                Self::find_supporting_block(
                    collisions,
                    block_positions,
                    &test_area.shift(Vector3::new(-movement.x, 0.0, -movement.z)),
                    &position,
                )
            },
        )
    }

    /// Vanilla `checkSupportingBlock`, for movement the client already resolved.
    pub(crate) fn check_supporting_block(
        &self,
        caller: &dyn EntityBase,
        on_ground: bool,
        movement: Vector3<f64>,
    ) {
        if !on_ground {
            self.on_ground_no_blocks.store(false, Ordering::Relaxed);
            self.supporting_block_pos.store(None);
            return;
        }
        let world = self.world.load();
        let position = self.pos.load();
        let find = |area: BoundingBox| {
            let (collisions, block_positions) = world.get_block_collisions(area, caller);
            Self::find_supporting_block(&collisions, &block_positions, &area, &position)
        };
        let test_area = Self::support_test_area(&self.bounding_box.load());
        let mut supporting = find(test_area);
        if supporting.is_none() && !self.on_ground_no_blocks.load(Ordering::Relaxed) {
            supporting = find(test_area.shift(Vector3::new(-movement.x, 0.0, -movement.z)));
        }
        self.supporting_block_pos.store(supporting);
        self.on_ground_no_blocks
            .store(supporting.is_none(), Ordering::Relaxed);
    }

    fn support_test_area(final_box: &BoundingBox) -> BoundingBox {
        BoundingBox::new(
            Vector3::new(final_box.min.x, final_box.min.y - 1.0e-6, final_box.min.z),
            Vector3::new(final_box.max.x, final_box.min.y, final_box.max.z),
        )
    }

    /// Vanilla `CollisionGetter.findSupportingBlock`: the colliding block closest to `position`.
    fn find_supporting_block(
        collisions: &[BoundingBox],
        block_positions: &[(usize, BlockPos)],
        area: &BoundingBox,
        position: &Vector3<f64>,
    ) -> Option<BlockPos> {
        let mut best: Option<(f64, BlockPos)> = None;
        let mut start = 0;
        for &(end, pos) in block_positions {
            if collisions[start..end].iter().any(|s| s.intersects(area)) {
                let distance = pos.to_centered_f64().squared_distance_to_vec(position);
                // Ties go to the larger position in vanilla `Vec3i.compareTo` order (y, z, x).
                let better = best.is_none_or(|(best_distance, best_pos)| {
                    distance < best_distance
                        || (distance == best_distance
                            && (best_pos.0.y, best_pos.0.z, best_pos.0.x)
                                < (pos.0.y, pos.0.z, pos.0.x))
                });
                if better {
                    best = Some((distance, pos));
                }
            }
            start = end;
        }
        best.map(|(_, pos)| pos)
    }

    /// Applies knockback to the entity, following vanilla Minecraft's mechanics.
    /// `LivingEntity.takeKnockback()`
    /// This function calculates the entity's new velocity based on the specified knockback strength and direction.
    ///
    /// Knockback resistance is not applied here, because it is a `LivingEntity`
    /// attribute and this is an `Entity` method. Callers modelling vanilla's
    /// `LivingEntity.knockback` scale `strength` with
    /// `combat::knockback_after_resistance` first; callers modelling vanilla's raw
    /// `Entity.push` (such as the ender dragon) pass `strength` unscaled.
    pub fn apply_knockback(&self, strength: f64, mut x: f64, mut z: f64, attacker: Option<&Self>) {
        if strength <= 0.0 {
            // No vanilla knockback, but plugins can still add one
            if let Some(knockback) =
                self.fire_knockback_events(strength, Vector3::default(), attacker)
                && knockback != Vector3::default()
            {
                self.velocity_dirty.store(true, Ordering::SeqCst);
                self.velocity.store(self.velocity.load() + knockback);
            }
            return;
        }

        // This has some vanilla magic

        while x.mul_add(x, z * z) < 1.0E-5 {
            x = (rand::random::<f64>() - rand::random::<f64>()) * 0.01;

            z = (rand::random::<f64>() - rand::random::<f64>()) * 0.01;
        }

        let var8 = Vector3::new(x, 0.0, z).normalize() * strength;

        let velocity = self.velocity.load();
        let target = Vector3::new(
            velocity.x / 2.0 - var8.x,
            if self.on_ground.load(Relaxed) {
                (velocity.y / 2.0 + strength).min(0.4)
            } else {
                velocity.y
            },
            velocity.z / 2.0 - var8.z,
        );
        let Some(knockback) = self.fire_knockback_events(strength, target - velocity, attacker)
        else {
            return;
        };
        self.velocity_dirty.store(true, Ordering::SeqCst);
        self.velocity.store(velocity + knockback);
    }

    /// Fires `EntityKnockbackEvent`, then `EntityKnockbackByEntityEvent` with an attacker
    /// -> `None` if cancelled, else the velocity change
    pub fn fire_knockback_events(
        &self,
        strength: f64,
        knockback: Vector3<f64>,
        attacker: Option<&Self>,
    ) -> Option<Vector3<f64>> {
        let Some(server) = self.world.load().server.upgrade() else {
            return Some(knockback);
        };
        let mut event =
            crate::plugin::api::events::entity::entity_knockback::EntityKnockbackEvent {
                entity_id: self.entity_id,
                hit_by_id: attacker.map(|attacker| attacker.entity_id),
                knockback,
                cancelled: false,
            };
        event = server.plugin_manager.fire_blocking(&server, event);
        let mut knockback = event.knockback;
        let mut cancelled = event.cancelled;
        if let Some(attacker) = attacker {
            let mut event = crate::plugin::api::events::entity::entity_knockback_by_entity::EntityKnockbackByEntityEvent::new(
                self.entity_id,
                attacker.entity_id,
                strength,
                knockback.x,
                knockback.y,
                knockback.z,
            );
            event.cancelled = cancelled;
            event = server.plugin_manager.fire_blocking(&server, event);
            knockback = Vector3::new(event.x, event.y, event.z);
            cancelled = event.cancelled;
        }
        (!cancelled).then_some(knockback)
    }

    // Part of LivingEntity.tickMovement() in yarn

    pub fn check_zero_velo(&self) {
        let mut motion = self.velocity.load();

        if self.entity_type == &EntityType::PLAYER {
            if motion.horizontal_length_squared() < 9.0E-6 {
                motion.x = 0.0;

                motion.z = 0.0;
            }
        } else {
            if motion.x.abs() < 0.003 {
                motion.x = 0.0;
            }

            if motion.z.abs() < 0.003 {
                motion.z = 0.0;
            }
        }

        if motion.y.abs() < 0.003 {
            motion.y = 0.0;
        }

        self.velocity.store(motion);
    }

    /// Vanilla `applyEffectsFromBlocks`: `stepOn` for the block under the feet, then the blocks
    /// the entity is inside. Returns whether the eyes are inside a suffocating block.
    // TODO: vanilla checks the blocks along every move of the tick, not only the final box.
    pub fn apply_effects_from_blocks(&self, caller: &dyn EntityBase) -> bool {
        if !caller.is_affected_by_blocks() {
            return false;
        }

        let world = self.world.load_full();
        if self.on_ground.load(Ordering::Relaxed) {
            let effect_pos = self.get_on_pos_legacy();
            let (effect_block, effect_state) = world.get_block_and_state(&effect_pos);
            world.block_registry.on_entity_step(
                effect_block,
                &world,
                caller,
                &effect_pos,
                effect_state,
            );
        }

        let bounding_box = self.bounding_box.load();
        let aabb = bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7);

        let min = aabb.min_block_pos();
        let max = aabb.max_block_pos();

        let eye_height = self.get_eye_height();
        let eye_width = f64::from(self.width()) * 0.8;
        let mut eye_level_box = aabb;
        let shrink_x = (aabb.max.x - aabb.min.x - eye_width) / 2.0;
        let shrink_z = (aabb.max.z - aabb.min.z - eye_width) / 2.0;
        eye_level_box.min.x += shrink_x;
        eye_level_box.max.x -= shrink_x;
        eye_level_box.min.z += shrink_z;
        eye_level_box.max.z -= shrink_z;
        eye_level_box.min.y += eye_height;
        eye_level_box.max.y = eye_level_box.min.y;

        // Vanilla `Entity.isInWall` returns false whenever `noPhysics` is set, even if
        // `isAffectedByBlocks` still runs block-inside effects (e.g. Vex).
        let can_suffocate = !self.no_physics.load(Relaxed);
        let mut suffocating = false;

        for pos in BlockPos::iterate(min, max) {
            let (block, state) = world.get_block_and_state(&pos);
            if state.is_air() {
                continue;
            }

            if can_suffocate && !suffocating && state.is_suffocating() {
                World::check_collision(
                    &bounding_box,
                    pos,
                    state,
                    true,
                    |collision_shape: &BoundingBox| {
                        if collision_shape.intersects(&eye_level_box) {
                            suffocating = true;
                        }
                    },
                );
            }

            let collision_shape = if block == &Block::POWDER_SNOW {
                crate::block::blocks::powder_snow::inside_collision_shape_for_entity(caller, &pos)
            } else {
                world
                    .block_registry
                    .get_inside_collision_shape(block, &world, state, &pos)
            };

            if bounding_box.intersects(&collision_shape.at_pos(pos)) {
                if block == &Block::POWDER_SNOW {
                    self.is_in_powder_snow.store(true, Relaxed);
                }
                if let Some(server_arc) = world.server.upgrade() {
                    world.block_registry.on_entity_collision(
                        block,
                        &world,
                        caller,
                        &pos,
                        state,
                        &server_arc,
                    );
                }
            }
        }

        suffocating
    }

    pub fn update_last_pos(&self) -> Vector3<f64> {
        let pos = self.pos.load();
        let old = self.last_pos.load();
        // A player's movement is its last client move, set by the move handlers
        if self.entity_type != &EntityType::PLAYER {
            self.movement.store(pos - old);
        }
        self.last_pos.store(pos);
        old
    }

    /// [`EntityBase::known_movement`] for callers holding only the base entity.
    pub fn known_movement(&self) -> Vector3<f64> {
        self.world
            .load()
            .get_entity_by_id(self.entity_id)
            .map_or_else(|| self.velocity.load(), |entity| entity.known_movement())
    }

    // updateWaterState() in yarn

    fn update_fluid_state(&self, caller: &dyn EntityBase) {
        let world = self.world.load();
        for fluid in self.update_fluid_interaction(caller) {
            world
                .block_registry
                .on_entity_collision_fluid(fluid, caller);
        }
    }

    fn fluid_interaction_box(&self, bounds: BoundingBox) -> Option<BoundingBox> {
        let bounds = bounds.expand(-0.001, -0.001, -0.001);
        let vehicle = self.get_vehicle();
        let Some(boat) = vehicle.as_ref().and_then(|vehicle| {
            vehicle
                .cast_any()
                .downcast_ref::<vehicle::boat::AbstractBoat>()
        }) else {
            return Some(bounds);
        };
        boat.modify_passenger_fluid_interaction_box(bounds)
    }

    /// Vanilla `Entity.updateFluidInteraction`: fluid flags and current push only, without the
    /// fluid's `entityInside` effects. Returns the fluids the entity is in.
    fn update_fluid_interaction(&self, caller: &dyn EntityBase) -> Vec<&'static Fluid> {
        let is_pushed = caller.is_pushed_by_fluids();
        let mut fluids = BTreeMap::new();
        let mut fluid_push = [Vector3::default(); 2];
        let mut fluid_n = [0; 2];
        let mut in_fluid = [false, false];
        let mut fluid_height: [f64; 2] = [0.0; 2];

        let entity_box = self.bounding_box.load();
        let Some(bounding_box) = self.fluid_interaction_box(entity_box) else {
            self.water_height.store(0.0);
            self.lava_height.store(0.0);
            self.touching_water.store(false, Relaxed);
            self.touching_lava.store(false, Relaxed);
            return Vec::new();
        };

        let min = bounding_box.min_block_pos();

        let max = BlockPos::new(
            bounding_box.max.x.ceil() as i32 - 1,
            bounding_box.max.y.ceil() as i32 - 1,
            bounding_box.max.z.ceil() as i32 - 1,
        );

        let world = self.world.load();

        for x in min.0.x..=max.0.x {
            for y in min.0.y..=max.0.y {
                for z in min.0.z..=max.0.z {
                    let pos = BlockPos::new(x, y, z);

                    let (fluid, state) = world.get_fluid_and_fluid_state(&pos);

                    if fluid.id != Fluid::EMPTY.id {
                        let surface_y =
                            f64::from(world.get_fluid_height(&pos, fluid, &state)) + f64::from(y);

                        if surface_y >= bounding_box.min.y {
                            let marginal_height = surface_y - entity_box.min.y;
                            let i = usize::from(fluid.matches_type(&Fluid::LAVA));

                            fluid_height[i] = fluid_height[i].max(marginal_height);

                            in_fluid[i] = true;
                            fluids.insert(fluid.id, fluid);

                            if !is_pushed {
                                continue;
                            }

                            let mut fluid_velo = world.get_fluid_velocity(pos, fluid, &state);

                            if fluid_height[i] < 0.4 {
                                fluid_velo = fluid_velo * fluid_height[i];
                            }

                            fluid_push[i] += fluid_velo;

                            fluid_n[i] += 1;
                        }
                    }
                }
            }
        }

        let [water_height, lava_height] = fluid_height;
        let [in_water, in_lava] = in_fluid;

        // Java refreshes the fluid depths before notifying the entry splash.
        let previous_water_height = self.water_height.swap(water_height);
        let previous_depths = [previous_water_height, self.lava_height.swap(lava_height)];

        if in_water {
            self.fall_distance.store(0.0);

            if !self.touching_water.load(Ordering::SeqCst)
                && !self.first_tick.load(Ordering::Relaxed)
            {
                let position = self.pos.load();
                let motion_epoch = self.vehicle_motion_epoch();
                caller.do_water_splash_effect(caller);
                if !self.water_contact_is_current(&world, position, motion_epoch) {
                    self.discard_obsolete_fluid_depths(fluid_height, previous_depths);
                    return Vec::new();
                }
            }
        }

        self.touching_water.store(in_water, Ordering::SeqCst);

        // Vanilla halves it once per tick through `isInLava`, which skips the first tick.
        if in_lava && !self.first_tick.load(Ordering::Relaxed) {
            self.fall_distance.store(self.fall_distance.load() / 2.0);
        }

        self.touching_lava.store(in_lava, Ordering::SeqCst);

        // Java dispatches the entry splash and publishes the water transition before applying currents.
        let mut impulse = self.fluid_impulse(WATER_PUSH_SPEED, fluid_push[0], fluid_n[0])
            + self.fluid_impulse(
                lava_push_speed(world.dimension.fast_lava),
                fluid_push[1],
                fluid_n[1],
            );
        // Java 26.4 applies the minimum once, using the combined current and resulting speed.
        if impulse != Vector3::default() {
            const MIN_CURRENT_SPEED: f64 = 0.003;
            const MIN_CURRENT_IMPULSE: f64 = MIN_CURRENT_SPEED * 1.5;
            let velocity = self.velocity.load();
            let length = impulse.length();
            if (velocity + impulse).horizontal_length_squared()
                < MIN_CURRENT_SPEED * MIN_CURRENT_SPEED
                && length > f64::from(1.0e-5f32)
                && length < MIN_CURRENT_IMPULSE
            {
                impulse = impulse / length * MIN_CURRENT_IMPULSE;
            }
            self.velocity.store(velocity + impulse);
        }

        // BTreeMap auto-sorts water before lava as in vanilla
        fluids.into_values().collect()
    }

    /// Withdraw the obsolete sample while preserving a fluid update made by the callback.
    fn discard_obsolete_fluid_depths(
        &self,
        [water_height, lava_height]: [f64; 2],
        [previous_water_height, previous_lava_height]: [f64; 2],
    ) {
        if !self.touching_water.load(Relaxed)
            && self.water_height.load().to_bits() == water_height.to_bits()
        {
            self.water_height.store(previous_water_height);
            if self.lava_height.load().to_bits() == lava_height.to_bits() {
                self.lava_height.store(previous_lava_height);
            }
        }
    }

    /// Vanilla `EntityFluidInteraction.CurrentAccumulator.getImpulse`.
    fn fluid_impulse(&self, speed: f64, push: Vector3<f64>, n: usize) -> Vector3<f64> {
        if n == 0 || push.length_squared() < f64::from(1.0e-5f32) {
            return Vector3::default();
        }
        let direction = if self.entity_type == &EntityType::PLAYER {
            push * (1.0 / n as f64)
        } else {
            push / push.length()
        };
        direction * speed
    }

    /// Vanilla `getOnPos(float)`: the supporting block, moved down to `offset` below the feet
    /// unless it is a fence (for small offsets), a wall or a fence gate.
    fn get_on_pos_with_offset(&self, offset: f32) -> BlockPos {
        let y = (self.pos.load().y - f64::from(offset)).floor() as i32;
        if let Some(supporting) = self.supporting_block_pos.load() {
            if offset <= ON_POS_OFFSET {
                return supporting;
            }
            let below = self.world.load().get_block(&supporting);
            if (offset <= 0.5 && below.has_tag(&tag::Block::MINECRAFT_FENCES))
                || below.has_tag(&tag::Block::MINECRAFT_WALLS)
                || below.has_built_in_tag(&tag::Block::MINECRAFT_FENCE_GATES)
            {
                return supporting;
            }
            return BlockPos::new(supporting.0.x, y, supporting.0.z);
        }

        let block_pos = self.block_pos.load();
        BlockPos::new(block_pos.0.x, y, block_pos.0.z)
    }

    fn get_block_with_y_offset(
        &self,
        offset: f32,
    ) -> (BlockPos, &'static Block, &'static BlockState) {
        let pos = self.get_on_pos_with_offset(offset);
        let (block, state) = self.world.load().get_block_and_state(&pos);
        (pos, block, state)
    }

    /// Vanilla `getOnPosLegacy`: the block that gets `stepOn`, `fallOn` and bounces.
    #[must_use]
    pub fn get_on_pos_legacy(&self) -> BlockPos {
        self.get_on_pos_with_offset(ON_POS_LEGACY_OFFSET)
    }

    /// Vanilla `getBlockStateOnLegacy`: the block under the feet for block effects such as
    /// soul speed.
    #[must_use]
    pub fn get_block_state_on_legacy(&self) -> (&'static Block, &'static BlockState) {
        self.world
            .load()
            .get_block_and_state(&self.get_on_pos_legacy())
    }

    // Entity.updateVelocity in yarn

    fn update_velocity_from_input(&self, movement_input: Vector3<f64>, speed: f64) {
        let final_input = self.movement_input_to_velocity(movement_input, speed);

        self.velocity.store(self.velocity.load() + final_input);
    }

    // Entity.movementInputToVelocity in yarn

    fn movement_input_to_velocity(&self, movement_input: Vector3<f64>, speed: f64) -> Vector3<f64> {
        let yaw = f64::from(self.yaw.load()).to_radians();

        let dist = movement_input.length_squared();

        if dist < 1.0e-7 {
            return Vector3::default();
        }

        let input = if dist > 1.0 {
            movement_input.normalize() * speed
        } else {
            movement_input * speed
        };

        let sin = yaw.sin();

        let cos = yaw.cos();

        Vector3::new(
            input.x.mul_add(cos, -(input.z * sin)),
            input.y,
            input.z.mul_add(cos, input.x * sin),
        )
    }

    #[must_use]
    pub fn get_on_pos(&self) -> BlockPos {
        self.get_on_pos_with_offset(ON_POS_OFFSET)
    }

    #[must_use]
    pub fn get_block_pos_below_that_affects_my_movement(&self) -> BlockPos {
        self.get_on_pos_with_offset(BELOW_AFFECTING_MOVEMENT_OFFSET)
    }

    #[must_use]
    #[expect(clippy::float_cmp)]
    pub fn get_block_speed_factor(&self) -> f32 {
        let world = self.world.load();
        let (block, _state) = world.get_block_and_state(&self.block_pos.load());
        let speed_factor_here = block.get_speed_factor();
        if block != &Block::WATER && block != &Block::BUBBLE_COLUMN {
            if speed_factor_here == 1.0 {
                let below_pos = self.get_block_pos_below_that_affects_my_movement();
                let (below_block, _below_state) = world.get_block_and_state(&below_pos);
                below_block.get_speed_factor()
            } else {
                speed_factor_here
            }
        } else {
            speed_factor_here
        }
    }

    #[expect(clippy::float_cmp)]
    fn get_jump_velocity_multiplier(&self) -> f32 {
        let f = self
            .world
            .load()
            .get_block(&self.block_pos.load())
            .jump_velocity_multiplier;

        let g = self
            .get_block_with_y_offset(BELOW_AFFECTING_MOVEMENT_OFFSET)
            .1
            .jump_velocity_multiplier;

        if f == 1f32 { g } else { f }
    }

    pub fn move_pos(&self, delta: Vector3<f64>) {
        self.set_pos(self.pos.load() + delta);
    }

    /// Resolves and applies motion without sending a position packet.
    /// Returns false after removal or a callback takes over a vehicle's movement.
    pub fn move_entity(&self, caller: &dyn EntityBase, motion: Vector3<f64>) -> bool {
        self.move_by(caller, MoverType::SelfMove, motion)
    }

    /// Vanilla `Entity.move`. Players are moved by their client, see
    /// `Player::apply_pushed_move` for pistons and shulkers.
    pub fn move_by(
        &self,
        caller: &dyn EntityBase,
        mover: MoverType,
        mut motion: Vector3<f64>,
    ) -> bool {
        if caller.get_player().is_some() {
            return true;
        }

        if self.no_physics.load(Ordering::Relaxed) {
            self.move_pos(motion);
            self.horizontal_collision.store(false, Ordering::Relaxed);
            self.vertical_collision.store(false, Ordering::Relaxed);
            self.vertical_collision_below
                .store(false, Ordering::Relaxed);
            self.on_ground.store(false, Ordering::Relaxed);
            return true;
        }

        if mover == MoverType::Piston {
            motion = self.limit_piston_movement(motion);
            if motion == Vector3::default() {
                return true;
            }
        }
        let motion = self.consume_stuck_speed_multiplier(motion, mover);
        let final_move = self.adjust_movement_for_collisions(motion, caller);
        let records_vehicle_movement =
            self.vehicle_movements.is_some() && caller.vehicle_contact_tick_reach().is_some();
        if !records_vehicle_movement
            || self.record_vehicle_movement(self.pos.load(), final_move, motion)
        {
            self.move_pos(final_move);
        }
        let vehicle_move = self.vehicle_movements.as_ref().map(|_| {
            (
                self.pos.load(),
                self.world.load_full(),
                self.vehicle_motion_epoch(),
            )
        });
        let still_current = || {
            !self.is_removed()
                && vehicle_move.as_ref().is_none_or(|(pos, world, revision)| {
                    self.pos.load() == *pos
                        && Arc::ptr_eq(world, &self.world.load())
                        && self.vehicle_motion_epoch() == *revision
                })
        };

        let clear_stale_history = || {
            if vehicle_move
                .as_ref()
                .is_some_and(|(_, _, revision)| self.vehicle_motion_epoch() == *revision)
            {
                // Raw position changes from a listener do not go through Entity::teleport.
                self.clear_vehicle_movement();
            }
        };
        // Vanilla `Mth.equal`: sideways cuts under 1e-5 are not a collision.
        let x_collision = (motion.x - final_move.x).abs() >= 1.0e-5;
        let z_collision = (motion.z - final_move.z).abs() >= 1.0e-5;
        let moved_vertically = motion.y.abs() > 0.0;
        let vertical_collision = motion.y != final_move.y;

        let (effect_pos, effect_block, effect_state) =
            self.get_block_with_y_offset(ON_POS_LEGACY_OFFSET);
        caller.check_fall_damage(caller, final_move.y, self.on_ground.load(Ordering::SeqCst));
        if !still_current() {
            clear_stale_history();
            return false;
        }

        if (moved_vertically && vertical_collision) || x_collision || z_collision {
            bouncy::restitute_movement_after_collisions(
                caller,
                effect_block,
                effect_state,
                x_collision,
                z_collision,
                &still_current,
                final_move,
            );
        }

        if still_current() {
            self.emit_movement(caller, final_move, &effect_pos, effect_state);
        }
        if !still_current() {
            clear_stale_history();
            return false;
        }

        // Vanilla `getBlockSpeedFactor` only slows X/Z.
        let speed_factor = f64::from(caller.get_block_speed_factor());
        self.velocity.store(
            self.velocity
                .load()
                .multiply(speed_factor, 1.0, speed_factor),
        );
        true
    }

    /// Vanilla `limitPistonMovement`: pistons move an entity at most `TICK_MOVEMENT` per axis
    /// each game tick, however many moving blocks hit it.
    pub(crate) fn limit_piston_movement(&self, movement: Vector3<f64>) -> Vector3<f64> {
        if movement.length_squared() <= 1.0e-7 {
            return movement;
        }
        let game_time = self.world.load().get_world_age();
        let mut deltas = self.piston_deltas.load();
        if deltas.game_time != game_time {
            deltas = PistonDeltas {
                game_time,
                amounts: [0.0; 3],
            };
        }
        let axis = if movement.x != 0.0 {
            Axis::X
        } else if movement.y != 0.0 {
            Axis::Y
        } else if movement.z != 0.0 {
            Axis::Z
        } else {
            return Vector3::default();
        };
        let index = axis as usize;
        let total = (movement.get_axis(axis) + deltas.amounts[index])
            .clamp(-piston::TICK_MOVEMENT, piston::TICK_MOVEMENT);
        let allowed = total - deltas.amounts[index];
        deltas.amounts[index] = total;
        self.piston_deltas.store(deltas);
        if allowed.abs() <= f64::from(1.0e-5f32) {
            return Vector3::default();
        }
        let mut limited = Vector3::default();
        limited.set_axis(axis, allowed);
        limited
    }

    /// Client proposals consume the same movement modifier as self-propelled movement.
    pub(crate) fn apply_stuck_speed_multiplier(&self, motion: Vector3<f64>) -> Vector3<f64> {
        self.consume_stuck_speed_multiplier(motion, MoverType::SelfMove)
    }

    fn consume_stuck_speed_multiplier(
        &self,
        motion: Vector3<f64>,
        mover: MoverType,
    ) -> Vector3<f64> {
        if self.no_physics.load(Relaxed) {
            return motion;
        }
        let multiplier = self.movement_multiplier.swap(Vector3::default());
        if multiplier.length_squared() <= 1.0e-7 {
            return motion;
        }
        self.velocity.store(Vector3::default());
        if mover == MoverType::Piston {
            motion
        } else {
            motion.multiply(multiplier.x, multiplier.y, multiplier.z)
        }
    }

    /// The emission part of vanilla `Entity.move` for movement the client already resolved,
    /// which is how players move.
    pub fn emit_client_movement(&self, caller: &dyn EntityBase, movement: Vector3<f64>) {
        let (effect_pos, _, effect_state) = self.get_block_with_y_offset(ON_POS_LEGACY_OFFSET);
        self.emit_movement(caller, movement, &effect_pos, effect_state);
    }

    fn emit_movement(
        &self,
        caller: &dyn EntityBase,
        movement: Vector3<f64>,
        effect_pos: &BlockPos,
        effect_state: &'static BlockState,
    ) {
        let emission = caller.movement_emission();
        if emission.emits_anything() && !caller.is_passenger() {
            self.apply_movement_emission(caller, emission, movement, effect_pos, effect_state);
        }
    }

    /// Vanilla `applyMovementEmissionAndPlaySound`.
    fn apply_movement_emission(
        &self,
        caller: &dyn EntityBase,
        emission: MovementEmission,
        movement: Vector3<f64>,
        effect_pos: &BlockPos,
        effect_state: &'static BlockState,
    ) {
        let moved_distance = (movement.length() * 0.6) as f32;
        let horizontal_moved_distance = (movement.horizontal_length() * 0.6) as f32;
        let supporting_pos = self.get_on_pos();
        let (supporting_block, supporting_state) =
            self.world.load().get_block_and_state(&supporting_pos);
        let climbing = Self::is_state_climbable(supporting_block);
        self.move_dist.store(
            self.move_dist.load()
                + if climbing {
                    moved_distance
                } else {
                    horizontal_moved_distance
                },
        );
        self.fly_dist.store(self.fly_dist.load() + moved_distance);

        if self.move_dist.load() > self.next_step.load() && !supporting_state.is_air() {
            let only_effect_state = supporting_pos == *effect_pos;
            let mut produced_side_effects = self.vibration_and_sound_effects_from_block(
                caller,
                effect_pos,
                effect_state,
                emission.emits_sounds(),
                only_effect_state,
                movement,
            );
            if !only_effect_state {
                produced_side_effects |= self.vibration_and_sound_effects_from_block(
                    caller,
                    &supporting_pos,
                    supporting_state,
                    false,
                    emission.emits_events(),
                    movement,
                );
            }

            if produced_side_effects {
                self.next_step.store(caller.next_step());
            } else if self.is_in_water() {
                self.next_step.store(caller.next_step());
                if emission.emits_sounds() {
                    self.water_swim_sound(caller);
                }
                if emission.emits_events() {
                    self.emit_own_game_event(caller, GameEvent::Swim);
                }
            }
        } else if supporting_state.is_air() && caller.is_flapping() {
            // Vanilla `processFlappingMovement`.
            caller.on_flap();
            if emission.emits_events() {
                self.emit_own_game_event(caller, GameEvent::Flap);
            }
        }
    }

    /// Vanilla `isStateClimbable`.
    fn is_state_climbable(block: &Block) -> bool {
        block.has_tag(&tag::Block::MINECRAFT_CLIMBABLE) || block == &Block::POWDER_SNOW
    }

    /// Vanilla `vibrationAndSoundEffectsFromBlock`.
    fn vibration_and_sound_effects_from_block(
        &self,
        caller: &dyn EntityBase,
        pos: &BlockPos,
        state: &'static BlockState,
        should_sound: bool,
        should_vibrate: bool,
        movement: Vector3<f64>,
    ) -> bool {
        if state.is_air() {
            return false;
        }
        let climbable = Self::is_state_climbable(state.id.to_block());
        let crouching = self.pose.load() == EntityPose::Crouching;
        if !(self.on_ground.load(Ordering::Relaxed)
            || climbable
            || crouching && movement.y == 0.0
            || caller.is_on_rails())
            || self.is_swimming()
        {
            return false;
        }
        if should_sound {
            caller.play_step_sound(pos, state);
            if self.should_play_amethyst_step_sound(state) {
                self.play_amethyst_step_sound(caller);
            }
        }
        if should_vibrate {
            self.world.load().emit_game_event_with_context(
                GameEvent::Step.name(),
                self.pos.load(),
                &crate::world::game_event::GameEventContext::new(Some(caller), Some(state)),
            );
        }
        true
    }

    fn should_play_amethyst_step_sound(&self, state: &BlockState) -> bool {
        state
            .id
            .to_block()
            .has_tag(&tag::Block::MINECRAFT_CRYSTAL_SOUND_BLOCKS)
            && self.tick_count.load(Ordering::Relaxed)
                >= self.last_crystal_sound_play_tick.load(Ordering::Relaxed) + 20
    }

    /// Vanilla `playAmethystStepSound`.
    fn play_amethyst_step_sound(&self, caller: &dyn EntityBase) {
        let tick_count = self.tick_count.load(Ordering::Relaxed);
        let ticks_since = tick_count - self.last_crystal_sound_play_tick.load(Ordering::Relaxed);
        let intensity = (self.crystal_sound_intensity.load() * 0.997f64.powi(ticks_since) as f32
            + 0.07)
            .min(1.0);
        self.crystal_sound_intensity.store(intensity);
        let pitch = (intensity * rand::random::<f32>()).mul_add(1.2, 0.5);
        let volume = intensity.mul_add(1.2, 0.1);
        caller.play_entity_sound(Sound::BlockAmethystBlockChime, volume, pitch);
        self.last_crystal_sound_play_tick
            .store(tick_count, Ordering::Relaxed);
    }

    /// Vanilla `getPrimaryStepSoundBlockPos`: the block above when it sounds from inside, like snow.
    pub fn get_primary_step_sound_block_pos(&self, affecting_pos: &BlockPos) -> BlockPos {
        let above_pos = affecting_pos.up();
        let above = self.world.load().get_block_state(&above_pos).id.to_block();
        if above.has_tag(&tag::Block::MINECRAFT_INSIDE_STEP_SOUND_BLOCKS)
            || above.has_tag(&tag::Block::MINECRAFT_COMBINATION_STEP_SOUND_BLOCKS)
        {
            above_pos
        } else {
            *affecting_pos
        }
    }

    /// Vanilla `waterSwimSound`: louder the faster the entity, or its controlling rider, swims.
    pub fn water_swim_sound(&self, caller: &dyn EntityBase) {
        let rider = caller.get_controlling_passenger();
        let (velocity, volume_modifier) = rider.as_ref().map_or_else(
            || (self.velocity.load(), 0.35),
            |rider| (rider.get_entity().velocity.load(), 0.4),
        );
        let speed = (velocity.x * velocity.x * 0.2
            + velocity.y * velocity.y
            + velocity.z * velocity.z * 0.2)
            .sqrt() as f32;
        caller.play_swim_sound((speed * volume_modifier).min(1.0));
    }

    /// The base `Entity.doWaterSplashEffect`. Clients spawn the bubble and splash particles
    /// themselves.
    pub fn water_splash_effect(&self, caller: &dyn EntityBase) {
        let rider = caller.get_controlling_passenger();
        let (velocity, volume_modifier) = rider.as_ref().map_or_else(
            || (self.velocity.load(), 0.2),
            |rider| (rider.get_entity().velocity.load(), 0.9),
        );
        let speed = ((velocity.x * velocity.x * 0.2
            + velocity.y * velocity.y
            + velocity.z * velocity.z * 0.2)
            .sqrt() as f32
            * volume_modifier)
            .min(1.0);
        let sound = if speed < 0.25 {
            caller.get_swim_splash_sound()
        } else {
            caller.get_swim_high_speed_splash_sound()
        };
        if let Some(sound) = sound {
            let world = self.world.load();
            let position = self.pos.load();
            let motion_epoch = self.vehicle_motion_epoch();
            let pitch = (rand::random::<f32>() - rand::random::<f32>()).mul_add(0.4, 1.0);
            caller.play_entity_sound(sound, speed, pitch);
            if !self.water_contact_is_current(&world, position, motion_epoch) {
                return;
            }
        }
        self.emit_own_game_event(caller, GameEvent::Splash);
    }

    /// A splash callback may supersede the sampled contact by relocating or removing the entity.
    fn water_contact_is_current(
        &self,
        world: &Arc<World>,
        position: Vector3<f64>,
        motion_epoch: u64,
    ) -> bool {
        !self.is_removed()
            && self.pos.load() == position
            && Arc::ptr_eq(world, &self.world.load())
            && self.vehicle_motion_epoch() == motion_epoch
    }

    /// Vanilla `gameEvent(event)`: at the entity, with itself as the source.
    pub(crate) fn emit_own_game_event(&self, caller: &dyn EntityBase, event: GameEvent) {
        self.world
            .load()
            .game_event(Some(caller), event, self.pos.load());
    }

    pub fn push_out_of_blocks(&self, center_pos: Vector3<f64>) {
        let block_pos = BlockPos::floored_v(center_pos);

        let delta = center_pos.sub(&block_pos.0.to_f64());

        let mut min_dist = f64::MAX;

        let mut direction = BlockDirection::Up;

        for dir in BlockDirection::all() {
            if dir == BlockDirection::Down {
                continue;
            }

            let offset = dir.to_offset();

            if self
                .world
                .load()
                .get_block_state(&block_pos.offset(offset))
                .is_full_cube()
            {
                continue;
            }

            let component = delta.get_axis(dir.to_axis().into());

            let dist = if dir.positive() {
                1.0 - component
            } else {
                component
            };

            if dist < min_dist {
                min_dist = dist;

                direction = dir;
            }
        }

        // TODO: vanilla rolls from the entity `random`; same odds, not seed-reproducible.
        let amplitude = rand::random::<f64>().mul_add(PUSH_OUT_RANDOM_SPEED, PUSH_OUT_MIN_SPEED);

        let axis = direction.to_axis().into();

        let sign = if direction.positive() { 1.0 } else { -1.0 };

        let mut velo = self.velocity.load();

        velo = velo * 0.75;

        velo.set_axis(axis, sign * amplitude);

        self.velocity.store(velo);
    }

    fn cancel_gateway(&self) {
        self.portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|portal| portal.portal_type == PortalType::EndGateway);
    }

    /// Advances the portal timer and, once it completes, teleports the entity and its passengers.
    fn tick_portal(&self, caller: &dyn EntityBase) {
        if self.portal_cooldown.load(Ordering::Relaxed) > 0 {
            self.portal_cooldown.fetch_sub(1, Ordering::Relaxed);
        }
        let Ok(mut manager_guard) = self.portal_manager.try_lock() else {
            return;
        };
        let mut should_remove = false;
        if let Some(portal_processor) = manager_guard.as_mut() {
            // Keep the accepted use alive across ticks until the world drains its result.
            if portal_processor.gateway_request.is_some() {
                return;
            }
            if portal_processor.process_portal_teleportation(
                &self.world.load(),
                caller,
                caller.can_use_portal(),
            ) {
                self.portal_cooldown
                    .store(self.default_portal_cooldown(), Ordering::Relaxed);

                let world_clone = self.world.load_full();
                let portal_type = portal_processor.portal_type;
                let dest_world_opt = portal_processor.destination_world.clone();
                let entry_pos = portal_processor.entry_position;
                let entity_id = self.entity_id;

                if let Some(server) = world_clone.server.upgrade() {
                    let revision = self.invalidate_pending_teleports();
                    let gateway_request =
                        (portal_type == PortalType::EndGateway).then(|| Arc::new(()));
                    portal_processor
                        .gateway_request
                        .clone_from(&gateway_request);
                    server.spawn_task(async move {
                        let entity = world_clone.get_entity_by_id(entity_id);
                        let Some(entity_arc) = entity.filter(|entity| {
                            entity.can_use_portal()
                                && entity.get_entity().teleport_revision() == revision
                                && Arc::ptr_eq(&entity.get_entity().world.load(), &world_clone)
                        }) else {
                            // A suspended pearl also needs completion on an aborted lookup.
                            if let Some(request) = gateway_request {
                                world_clone
                                    .queue_portal_teleport(
                                        entity_id,
                                        revision,
                                        TeleportCause::EndGateway,
                                        crate::world::portal::PortalDestination::Gateway(
                                            request, None,
                                        ),
                                    )
                                    .await;
                            }
                            return;
                        };
                        let transition = portal_type
                            .get_portal_destination(
                                &world_clone,
                                dest_world_opt,
                                entity_arc.as_ref(),
                                entry_pos,
                                gateway_request,
                            )
                            .await;

                        if let Some(transition) = transition {
                            let cause = match portal_type {
                                PortalType::Nether => TeleportCause::NetherPortal,
                                PortalType::End => TeleportCause::EndPortal,
                                PortalType::EndGateway => TeleportCause::EndGateway,
                            };
                            world_clone
                                .queue_portal_teleport(entity_id, revision, cause, transition)
                                .await;
                        }
                    });
                }
            } else if portal_processor.portal_time == 0 {
                should_remove = true;
            }
        }
        if should_remove {
            *manager_guard = None;
        }
    }

    fn prepare_end_platform(&self, world: &Arc<World>, position: Vector3<f64>) -> bool {
        // A plugin can protect part of the platform without blocking the landing.
        crate::world::portal::end::EndPortal::create_platform(world)
            || world.no_block_collision(
                self.current_bounding_box(position, &self.entity_dimension.load()),
            )
    }

    /// Vanilla `Entity.canTeleport`, including the ender pearl's owner check.
    fn can_teleport(entity: &dyn EntityBase, source: &World, destination: &World) -> bool {
        if source.dimension != Dimension::THE_END || destination.dimension != Dimension::OVERWORLD {
            return true;
        }
        let needs_credits = |passenger: &Arc<dyn EntityBase>| {
            passenger
                .get_player()
                .is_some_and(|player| !player.seen_credits.load(Ordering::Relaxed))
        };
        let base = entity.get_entity();
        if base
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(needs_credits)
        {
            return false;
        }
        base.entity_type != &EntityType::ENDER_PEARL
            || !entity
                .get_owner_entity()
                .as_ref()
                .is_some_and(needs_credits)
    }

    fn passenger_teleports(&self) -> PassengerTeleports {
        Arc::new(
            self.get_indirect_passengers()
                .map(|rider| {
                    let base = rider.get_entity();
                    (base.entity_id, base.passenger_revision())
                })
                .collect(),
        )
    }

    fn begin_cargo_portal(
        source_world: &Arc<World>,
        entity_arc: &Arc<dyn EntityBase>,
        transition: &TeleportTransition,
    ) -> Option<u64> {
        let destination = &transition.new_world;
        let entity = entity_arc.get_entity();
        let cargo = !Arc::ptr_eq(source_world, destination)
            && entity_arc.get_player().is_none()
            && (entity.is_boat_or_minecart()
                || (entity.has_passengers() && entity_arc.is_living_or_vehicle())
                || carries_transfer_cargo(entity_arc.as_ref())
                || entity
                    .get_indirect_passengers()
                    .any(|rider| carries_transfer_cargo(rider.as_ref())));
        cargo.then(|| {
            entity
                .portal_epoch
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1)
        })
    }

    // Independent moves survive one dismount. A new seat supersedes the
    // request even when a listener releases that seat before returning.
    fn independent_ride_current(&self, revision: u64) -> bool {
        let current = self.riding_revision();
        current == revision || (current == revision.wrapping_add(1) && !self.has_vehicle())
    }

    pub(crate) fn command_transfer_current(&self, revision: u64, epoch: u64) -> bool {
        self.independent_ride_current(revision)
            && self.portal_epoch.load(Ordering::Acquire) == epoch
    }

    pub(crate) fn transfer_current(&self, revision: u64, epoch: u64) -> bool {
        self.riding_revision() == revision && self.portal_epoch.load(Ordering::Acquire) == epoch
    }

    pub(crate) fn complete_portal_teleport(
        source: &Arc<World>,
        carrier: &Arc<dyn EntityBase>,
        cause: TeleportCause,
        transition: crate::world::portal::TeleportTransition,
        ticket: Option<Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        // Keep ordinary entities on their own teleport paths (e.g. item merging).
        // If unload is undecided, defer before running any observable callbacks.
        let destination = transition.new_world.clone();
        let _admission = if Arc::ptr_eq(source, &destination) || carrier.get_player().is_some() {
            None
        } else {
            let (Ok(from), Ok(to)) = (
                source.transfers_open.try_read(),
                destination.transfers_open.try_read(),
            ) else {
                let entity = carrier.get_entity();
                source.retry_portal_teleport(
                    entity.entity_id,
                    entity.teleport_revision(),
                    cause,
                    crate::world::portal::PortalDestination::Retry {
                        stage: crate::world::portal::RetryStage::AwaitAdmission,
                        transition,
                        revision: entity.riding_revision(),
                        epoch: entity
                            .portal_epoch
                            .fetch_add(1, Ordering::AcqRel)
                            .wrapping_add(1),
                    },
                    ticket,
                );
                return;
            };
            if !*from || !*to {
                return;
            }
            Some((from, to))
        };
        Self::apply_portal_teleport(source, carrier, cause, transition, ticket);
    }

    /// Runs a resolved portal transition synchronously on `source_world`'s tick, like
    /// vanilla `handlePortal` -> `teleport`. A non-player changing world takes its
    /// passengers along (`teleportCrossDimension`); a player leaves them behind.
    fn apply_portal_teleport(
        source_world: &Arc<World>,
        entity_arc: &Arc<dyn EntityBase>,
        cause: TeleportCause,
        transition: TeleportTransition,
        ticket: Option<Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        let entity = entity_arc.get_entity();
        let teleport_revision = entity.teleport_revision();
        let epoch = Self::begin_cargo_portal(source_world, entity_arc, &transition);
        let local = Arc::ptr_eq(source_world, &transition.new_world);
        let passengers = (epoch.is_some() || (local && entity.has_passengers()))
            .then(|| entity.passenger_teleports());
        let revision = entity.riding_revision();
        let can_enter = || {
            entity.riding_revision() == revision
                && entity.teleport_revision() == teleport_revision
                && epoch.is_none_or(|value| entity.portal_epoch.load(Ordering::Acquire) == value)
                && entity_arc.can_use_portal()
                && Arc::ptr_eq(&entity.world.load(), source_world)
        };
        let dest_world = &transition.new_world;
        if !can_enter()
            || !source_world.is_allowed_to_enter_portal(dest_world)
            || !Self::can_teleport(entity_arc.as_ref(), source_world, dest_world)
        {
            return;
        }
        // Breaking blocks for the platform can run plugins that move or mount the entrant.
        if cause == TeleportCause::EndPortal
            && source_world.dimension != Dimension::THE_END
            && !entity_arc.is_spectator()
            && (!entity.prepare_end_platform(dest_world, transition.position) || !can_enter())
        {
            return;
        }

        if let Some(player) = entity_arc.get_player()
            && !local
        {
            player.schedule_portal_transfer(transition, cause, revision, ticket);
            return;
        }

        // after the lookup, so passengers don't get the movement during it
        let (old_yaw, old_pitch) = Self::teleport_look(entity_arc.as_ref());
        let old_pos = entity.pos.load();
        // A relative turn applies to this rotation, not the one before the lookup.
        let rotation = |angle: Option<f32>, old: f32| {
            if transition.relative_rotation {
                (angle.map(|turn| old + turn), angle)
            } else {
                (angle, angle.map(|new| new - old))
            }
        };
        let (yaw, yaw_delta) = rotation(transition.yaw, old_yaw);
        let (pitch, pitch_delta) = rotation(transition.pitch, old_pitch);

        if let (Some(epoch), Some(passengers)) = (epoch, &passengers) {
            if let Some(position) = entity.teleport_event_destination(transition.position, cause)
                && can_enter()
            {
                Self::finish_cargo_portal(
                    source_world,
                    entity_arc,
                    cause,
                    &TeleportTransition {
                        position: entity_arc.teleport_position(position),
                        yaw,
                        pitch,
                        relative_rotation: false,
                        ..transition
                    },
                    teleport_revision,
                    revision,
                    epoch,
                    &TransferRole::Root,
                    passengers,
                    ticket.as_ref(),
                );
            }
            return;
        }

        let Some(position) = entity_arc.teleport_with_cause(
            transition.position,
            yaw,
            pitch,
            dest_world.clone(),
            cause,
        ) else {
            return;
        };

        if entity_arc.get_player().is_some() {
            return;
        }
        Self::place_exit_ticket(&transition, cause, position);

        // Vanilla `teleportSameDimension`. A player's riders stay seated and follow it,
        // as vanilla `ServerPlayer.teleport` leaves them be.
        if local
            && let Some(passengers) = passengers
            && entity.teleport_revision() == teleport_revision.wrapping_add(1)
        {
            Self::teleport_passengers_with_vehicle(
                entity,
                old_pos,
                position,
                (yaw_delta, pitch_delta),
                dest_world,
                cause,
                &passengers,
            );
        }
    }

    /// Resume the approved move without repeating plugin offsets or platform creation.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn finish_cargo_portal(
        source: &Arc<World>,
        carrier: &Arc<dyn EntityBase>,
        cause: TeleportCause,
        transition: &crate::world::portal::TeleportTransition,
        teleport_revision: u64,
        revision: u64,
        epoch: u64,
        role: &TransferRole,
        passengers: &PassengerTeleports,
        ticket: Option<&Arc<pumpkin_world::level::FetchTicket>>,
    ) {
        let entity = carrier.get_entity();
        // A passenger follows an approved carrier. Retrying its seat must
        // not impose portal entry rules that the immediate move never used.
        if entity.teleport_revision() != teleport_revision
            || !entity.transfer_current(revision, epoch)
            || !Arc::ptr_eq(&entity.world.load(), source)
            || (matches!(role, TransferRole::Root)
                && (!carrier.can_use_portal()
                    || !Self::can_teleport(carrier.as_ref(), source, &transition.new_world)))
        {
            return;
        }
        let Some(moved) = entity.transfer_to_world(
            source,
            transition,
            cause,
            TransferOrigin::Approved {
                teleport_revision,
                revision,
                epoch,
                role,
                ticket,
            },
            passengers,
        ) else {
            return;
        };
        if let TransferRole::Passenger(Some(seat)) = role
            && let Some(parent) = seat.vehicle(&transition.new_world)
        {
            let base = parent.get_entity();
            base.restore_passenger_link(&parent, &moved.entity, Some(seat), || {
                moved.current() && seat.current(base)
            });
        } else if matches!(role, TransferRole::Root) {
            Self::place_exit_ticket(transition, cause, transition.position);
        }
    }

    fn place_exit_ticket(
        transition: &TeleportTransition,
        cause: TeleportCause,
        position: Vector3<f64>,
    ) {
        if matches!(
            cause,
            TeleportCause::NetherPortal | TeleportCause::EndPortal | TeleportCause::EndGateway
        ) {
            transition.new_world.place_portal_ticket(
                transition
                    .portal_ticket
                    .unwrap_or_else(|| BlockPos::floored_v(position)),
            );
        }
    }

    // Relative rotations start from the look owed to the player, even when
    // a client look arrived before the previous position reached the writer.
    fn teleport_look(entity: &dyn EntityBase) -> (f32, f32) {
        entity.get_player().map_or_else(
            || {
                let base = entity.get_entity();
                (base.yaw.load(), base.pitch.load())
            },
            Player::position_look,
        )
    }

    /// Moves the passengers of a vehicle that teleported within its world from
    /// `old_position` to `position`. Each one stays mounted and keeps its offset and
    /// its rotation relative to the vehicle (vanilla `calculatePassengerTransition`).
    /// A passenger whose teleport a plugin cancelled is unlinked from its vehicle.
    fn teleport_passengers_with_vehicle(
        entity: &Self,
        old_position: Vector3<f64>,
        position: Vector3<f64>,
        rotation: (Option<f32>, Option<f32>),
        world: &Arc<World>,
        cause: TeleportCause,
        requests: &PassengerTeleports,
    ) {
        let (yaw_delta, pitch_delta) = rotation;
        let carrier_current = entity.teleport_ride_guard(cause);
        let passengers = entity.passengers_with_revisions();
        for (passenger, revision) in passengers {
            let passenger_entity = passenger.get_entity();
            if !carrier_current() {
                return;
            }
            let Some(original) = requests.get(&passenger_entity.entity_id) else {
                continue;
            };
            if original.riding != revision || passenger_entity.riding_revision() != revision {
                continue;
            }
            let passenger_old_position = passenger_entity.pos.load();
            let destination = position + (passenger_old_position - old_position);
            let (yaw, pitch) = Self::teleport_look(passenger.as_ref());
            let yaw = yaw_delta.map(|delta| yaw + delta);
            let pitch = pitch_delta.map(|delta| pitch + delta);
            // A newer independent request owns this passenger. Release only
            // the original seat, just as for a veto, without replaying its event.
            let moved = if passenger_entity.teleport_revision() != original.teleport {
                None
            } else {
                passenger.get_player().map_or_else(
                    || passenger.teleport_with_cause(destination, yaw, pitch, world.clone(), cause),
                    |player| player.teleport_as_passenger(destination, yaw, pitch, world, cause),
                )
            };
            if !carrier_current() {
                return;
            }
            let Some(passenger_position) = moved else {
                // Both the teleport and the exit listeners can replace this attachment.
                let id = passenger_entity.entity_id;
                entity.remove_passenger_validated(
                    id,
                    PassengerRemoval::Teleport,
                    Some(revision),
                    &carrier_current,
                    || true,
                );
                entity.detach_passenger_if_current(id, None, Some(revision), &carrier_current);
                continue;
            };
            if passenger_entity.riding_revision() == revision
                && passenger.get_player().is_none()
                && passenger_entity.teleport_revision() == original.teleport.wrapping_add(1)
            {
                Self::teleport_passengers_with_vehicle(
                    passenger_entity,
                    passenger_old_position,
                    passenger_position,
                    rotation,
                    world,
                    cause,
                    requests,
                );
            }
        }
    }

    pub fn try_use_portal(
        &self,
        caller: &dyn EntityBase,
        portal_world: Arc<World>,
        pos: BlockPos,
        portal_type: PortalType,
    ) -> bool {
        if !caller.can_use_portal() {
            return false;
        }
        let mut portal_event =
            crate::plugin::api::events::entity::entity_portal::EntityPortalEvent::new(
                self.entity_id,
                pos,
            );
        if let Some(server) = self.world.load().server.upgrade() {
            portal_event = server.plugin_manager.fire_blocking(&server, portal_event);
        }
        if portal_event.cancelled {
            return false;
        }

        // Vanilla `EndPortalBlock.entityInside`: the End's exit portal rolls the
        // credits for a player who has not seen them, before any cooldown. A Nether
        // portal in the End does not.
        let world = self.world.load();
        if world.dimension == Dimension::THE_END
            && portal_type == PortalType::End
            && let Some(player) = caller.get_player()
            && let Some(player) = self.world.load().get_player_by_uuid(player.gameprofile.id)
            && player.start_end_credits()
        {
            return true;
        }

        if self.portal_cooldown.load(Ordering::Relaxed) > 0 {
            self.portal_cooldown
                .store(self.default_portal_cooldown(), Ordering::Relaxed);
            return true;
        }

        let Some(server) = portal_world.server.upgrade() else {
            return false;
        };

        if (portal_world.dimension == Dimension::THE_NETHER && !server.basic_config.allow_nether)
            || (portal_world.dimension == Dimension::THE_END && !server.basic_config.allow_end)
        {
            return false;
        }

        let mut manager = self
            .portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if manager.as_ref().is_none_or(|current| {
            current.portal_type != portal_type || current.gateway_request.is_some()
        }) {
            *manager = Some(PortalProcessor::new(portal_type, pos, portal_world));
        } else if let Some(current) = manager.as_mut() {
            if current.inside_portal_this_tick {
                return true;
            }
            current.entry_position = pos;
            current.inside_portal_this_tick = true;
        }
        true
    }

    /// Extinguishes this entity.
    pub fn extinguish(&self) {
        self.fire_ticks.store(0, Ordering::Relaxed);
    }

    /// Maximum freeze ticks (7 seconds at 20 tps)
    pub const MAX_FROZEN_TICKS: i32 = 140;

    /// Freeze damage is dealt every 40 ticks when fully frozen
    const FREEZE_DAMAGE_INTERVAL: i32 = 40;

    /// Check if the entity is currently in powder snow.
    ///
    /// The flag is reset at the start of each tick and set while processing
    /// block collisions for the current tick.
    pub fn is_in_powder_snow(&self) -> bool {
        self.is_in_powder_snow.load(Ordering::Relaxed)
    }

    /// Check if this entity type is immune to freezing
    pub fn is_freeze_immune(&self) -> bool {
        self.entity_type
            .has_tag(&tag::EntityType::MINECRAFT_IMMUNE_TO_FREEZING)
    }

    /// Mirrors vanilla `LivingEntity#canFreeze`: spectators, entities wearing freeze-immune
    /// wearables (e.g. leather armor) and burning entities cannot freeze.
    fn can_freeze(&self, caller: &dyn EntityBase) -> bool {
        if caller.get_mob().is_some_and(|mob| !mob.mob_can_freeze()) {
            return false;
        }

        if caller.is_spectator()
            || caller
                .get_living_entity()
                .is_some_and(LivingEntity::is_wearing_freeze_immune_wearables)
        {
            return false;
        }

        !self.is_freeze_immune() && !self.is_on_fire()
    }

    /// Ticks the frozen state of the entity.
    /// In powder snow and freezeable: `frozen_ticks` increases by 1 (up to `MAX_FROZEN_TICKS`)
    /// Unless freezing in powder snow or from the Freezing effect: `frozen_ticks` decreases by 2
    /// When fully frozen, deals 1 damage (1.5 with the Freezing effect) every 40 ticks
    pub fn tick_frozen(&self, caller: &dyn EntityBase) {
        let can_freeze = self.can_freeze(caller);
        let in_powder_snow = self.is_in_powder_snow();
        let has_freezing_effect = caller
            .get_living_entity()
            .is_some_and(|living| living.has_effect(&StatusEffect::FREEZING));
        let old_frozen_ticks = self.frozen_ticks.load(Ordering::Relaxed);

        let mut new_frozen_ticks = old_frozen_ticks;
        if in_powder_snow && can_freeze {
            new_frozen_ticks = (new_frozen_ticks + 1).min(Self::MAX_FROZEN_TICKS);
        }
        if !can_freeze || !in_powder_snow && !has_freezing_effect {
            new_frozen_ticks = (new_frozen_ticks - 2).max(0);
        }

        // Only update and send metadata if the value changed
        if new_frozen_ticks != old_frozen_ticks {
            self.frozen_ticks.store(new_frozen_ticks, Ordering::Relaxed);
            let mut bedrock_meta = SyncedActorDataList::new();
            bedrock_meta.set(
                entity_data_key::FREEZING_EFFECT_STRENGTH,
                MetadataValue::Float(new_frozen_ticks as f32),
            );
            self.set_synced_data(
                tracked_data::entity::DATA_TICKS_FROZEN,
                VarInt(new_frozen_ticks),
            );
            self.send_bedrock_actor_data(&bedrock_meta);
        }

        // Vanilla parity: full-freeze damage is tick-phase based.
        if can_freeze
            && new_frozen_ticks >= Self::MAX_FROZEN_TICKS
            && self.tick_count.load(Ordering::Relaxed) % Self::FREEZE_DAMAGE_INTERVAL == 0
        {
            let world = self.world.load_full();
            if world.level_info.load().game_rules.freeze_damage
                && let Some(entity) = world.get_entity_by_id(self.entity_id)
            {
                let damage = if has_freezing_effect {
                    effect::freezing::FreezingMobEffect::DAMAGE_VALUE
                } else {
                    1.0
                };
                entity.damage(entity.as_ref(), damage, DamageType::FREEZE);
            }
        }
    }

    /// Vanilla `Entity.freezeForTicks`.
    pub fn freeze_for_ticks(&self, caller: &dyn EntityBase, ticks: i32) {
        if self.can_freeze(caller) {
            self.set_frozen_ticks((self.get_frozen_ticks() + ticks).min(Self::MAX_FROZEN_TICKS));
        }
    }

    /// Sets the number of ticks the entity has been frozen.
    pub fn set_frozen_ticks(&self, ticks: i32) {
        let new_frozen_ticks = ticks.clamp(0, Self::MAX_FROZEN_TICKS);
        self.frozen_ticks.store(new_frozen_ticks, Ordering::Relaxed);
        let mut bedrock_meta = SyncedActorDataList::new();
        bedrock_meta.set(
            entity_data_key::FREEZING_EFFECT_STRENGTH,
            MetadataValue::Float(new_frozen_ticks as f32),
        );
        self.set_synced_data(
            tracked_data::entity::DATA_TICKS_FROZEN,
            VarInt(new_frozen_ticks),
        );
        self.send_bedrock_actor_data(&bedrock_meta);
    }

    /// Returns the number of ticks the entity has been frozen.
    pub fn get_frozen_ticks(&self) -> i32 {
        self.frozen_ticks.load(Ordering::Relaxed)
    }

    pub(crate) fn turn_toward_rider(&self, controller: &Player, fraction: f32) {
        let rider = controller.get_entity();
        let yaw = self.yaw.load();
        let turn = pumpkin_util::math::wrap_degrees(rider.yaw.load() - yaw);
        let yaw = yaw + turn * fraction;
        self.set_rotation(yaw, rider.pitch.load() * 0.5);
        self.body_yaw.store(yaw);
    }

    pub(crate) fn follow_rider_rotation(&self, controller: &Player) {
        let rider = controller.get_entity();
        let yaw = rider.yaw.load();
        self.set_rotation(yaw, rider.pitch.load() * 0.5);
        self.body_yaw.store(yaw);
    }

    /// Sets the entity yaw and pitch.
    pub fn set_rotation(&self, yaw: f32, pitch: f32) {
        // TODO
        self.yaw.store(yaw);
        // Java players have no separate head-yaw packet from the client- look yaw is also head yaw.
        // Bedrock `MovePlayer` / `MoveActorDelta` need this field, not only `yaw`.
        self.head_yaw.store(yaw);
        self.set_pitch(pitch);
    }

    pub fn set_pitch(&self, pitch: f32) {
        self.pitch.store(pitch.clamp(-90.0, 90.0) % 360.0);
    }

    /// Removes the `Entity` from their current `World`
    pub(crate) fn kill_and_emit_event(&self, caller: &dyn EntityBase) {
        if self
            .world
            .load()
            .remove_entity_with_reason(caller, RemovalReason::Killed)
        {
            self.emit_own_game_event(caller, GameEvent::EntityDie);
        }
    }

    pub fn remove(&self) {
        self.world.load().remove_entity(self);
    }

    /// Vanilla `ClientboundAddEntityPacket(entity, serverEntity)`: tracker, not live.
    /// Players live: tracker skips `send_changes` for them.
    fn spawn_state(&self) -> SpawnState {
        if self.entity_type == &EntityType::PLAYER {
            SpawnState {
                pos: self.pos.load(),
                velocity: self.velocity.load(),
                pitch: pack_degrees(self.pitch.load()),
                yaw: pack_degrees(self.yaw.load()),
                head_yaw: pack_degrees(self.head_yaw.load()),
            }
        } else {
            SpawnState {
                pos: self.last_sent_pos.load(),
                velocity: self.last_sent_velocity.load(),
                pitch: self.last_sent_pitch.load(Relaxed),
                yaw: self.last_sent_yaw.load(Relaxed),
                head_yaw: self.last_sent_head_yaw.load(Relaxed),
            }
        }
    }

    fn spawn_data(&self) -> VarInt {
        if self.entity_type == &EntityType::WARDEN {
            return VarInt(i32::from(self.pose.load() == EntityPose::Emerging));
        }
        self.data.load(Relaxed).into()
    }

    pub fn create_spawn_packet(&self) -> CSpawnEntity {
        let spawn = self.spawn_state();
        CSpawnEntity::new_packed(
            VarInt(self.entity_id),
            self.entity_uuid,
            VarInt(i32::from(self.entity_type.id)),
            spawn.pos,
            spawn.pitch,
            spawn.yaw,
            spawn.head_yaw, // todo: head_yaw and yaw are swapped, find out why
            self.spawn_data(),
            spawn.velocity,
        )
    }

    pub fn width(&self) -> f32 {
        self.entity_dimension.load().width
    }

    pub fn height(&self) -> f32 {
        self.entity_dimension.load().height
    }

    pub fn set_sneaking(&self, sneaking: bool) {
        //assert!(self.sneaking.load(Relaxed) != sneaking);
        self.sneaking.store(sneaking, Relaxed);
        self.set_flag(Flag::Sneaking, sneaking);
    }
    pub fn is_sneaking(&self) -> bool {
        self.sneaking.load(Ordering::Relaxed)
    }

    /// Vanilla `Entity.isDescending` uses the Shift input flag.
    #[must_use]
    pub fn is_descending(&self) -> bool {
        self.is_sneaking()
    }

    #[must_use]
    pub fn is_swimming(&self) -> bool {
        self.swimming.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_visually_swimming(&self) -> bool {
        self.pose.load() == EntityPose::Swimming
    }

    #[must_use]
    pub fn is_in_water(&self) -> bool {
        self.touching_water.load(Ordering::Relaxed)
    }

    /// Vanilla `isInLiquid`
    #[must_use]
    pub fn is_in_liquid(&self) -> bool {
        self.is_in_water() || self.touching_lava.load(Ordering::Relaxed)
    }

    pub fn is_in_water_or_rain(&self) -> bool {
        self.is_in_water() || self.is_in_rain()
    }

    fn is_in_rain(&self) -> bool {
        let world = self.world.load();
        let pos = self.block_pos.load();
        world.is_raining_at(&pos)
            || world.is_raining_at(&BlockPos::new(
                pos.0.x,
                self.bounding_box.load().max.y.floor() as i32,
                pos.0.z,
            ))
    }

    #[must_use]
    pub fn is_submerged_in(&self, fluid_to_match: &Fluid) -> bool {
        let pos = self.pos.load();
        let eye_y = pos.y + self.get_eye_height();
        let eye_pos = BlockPos::floored(pos.x, eye_y, pos.z);
        let world = self.world.load();
        let (fluid, state) = world.get_fluid_and_fluid_state(&eye_pos);
        fluid.matches_type(fluid_to_match)
            && eye_y
                <= f64::from(eye_pos.0.y)
                    + f64::from(world.get_fluid_height(&eye_pos, fluid, &state))
    }

    #[must_use]
    pub fn is_submerged_in_water(&self) -> bool {
        let pos = self.pos.load();
        let eye_y = pos.y + self.get_eye_height();
        let fluid_box = self.bounding_box.load().contract_all(0.001);
        // Include the block below an exact eye boundary, within vanilla's fluid scan box.
        let min_y = (eye_y - 1.0).ceil().max(fluid_box.min.y.floor()) as i32;
        let max_y = eye_y.floor().min(fluid_box.max.y.ceil() - 1.0) as i32;
        let world = self.world.load();
        for y in min_y..=max_y {
            let eye_pos = BlockPos::floored(pos.x, f64::from(y), pos.z);
            let (fluid, state) = world.get_fluid_and_fluid_state(&eye_pos);
            if fluid.matches_type(&Fluid::WATER)
                && f64::from(y) + f64::from(world.get_fluid_height(&eye_pos, fluid, &state))
                    >= fluid_box.min.y
                && eye_y
                    <= f64::from(y)
                        + f64::from(world.get_fluid_height_for_camera(&eye_pos, fluid, &state))
            {
                return true;
            }
        }
        false
    }

    pub fn is_in_clouds(&self) -> bool {
        let world = self.world.load();
        // Fully transparent clouds disable cloud effects (vanilla CLOUD_COLOR.w() == 0.0).
        // Biome-specific cloud height/color overrides remain a parity gap.
        if world
            .dimension
            .cloud_color
            .is_some_and(|color| ((color as u32) >> 24) == 0)
        {
            return false;
        }
        world.dimension.cloud_height.is_some_and(|cloud_height| {
            let y = self.pos.load().y;
            let height = f64::from(self.height());
            let cloud_height = f64::from(cloud_height);
            y + height >= cloud_height && y <= cloud_height + 4.0
        })
    }

    #[must_use]
    pub fn is_above_shape(&self, shape: &BoundingBox, pos: &BlockPos) -> bool {
        self.bounding_box.load().min.y > f64::from(pos.0.y) + shape.max.y - f64::from(1.0e-5f32)
    }

    #[must_use]
    pub fn is_under_water(&self) -> bool {
        self.is_in_water() && self.is_submerged_in_water()
    }

    #[must_use]
    pub fn is_visually_crawling(&self) -> bool {
        self.is_visually_swimming() && !self.is_in_water()
    }

    pub fn set_swimming(&self, swimming: bool) {
        if self.swimming.load(Ordering::Relaxed) != swimming {
            let mut event =
                crate::plugin::api::events::entity::entity_toggle_swim::EntityToggleSwimEvent::new(
                    self.entity_id,
                    swimming,
                );
            if let Some(server) = self.world.load().server.upgrade() {
                event = server.plugin_manager.fire_blocking(&server, event);
            }
            if event.cancelled {
                return;
            }
            self.swimming.store(event.is_swimming, Relaxed);
            self.set_flag(Flag::Swimming, event.is_swimming);
        }
    }

    /// Sets whether the entity is invisible and sends updated metadata.
    pub fn set_invisible(&self, invisible: bool) {
        if self.invisible.load(Ordering::Relaxed) != invisible {
            self.invisible.store(invisible, Relaxed);
            self.set_flag(Flag::Invisible, invisible);
        }
    }

    pub fn set_glowing(&self, glowing: bool) {
        self.has_glowing_tag.store(glowing, Ordering::Relaxed);
        self.update_glowing_flag();
    }

    pub fn set_glowing_from_effect(&self, glowing: bool) {
        self.glowing_from_effect.store(glowing, Ordering::Relaxed);
        self.update_glowing_flag();
    }

    fn update_glowing_flag(&self) {
        let glowing = self.has_glowing_tag.load(Ordering::Relaxed)
            || self.glowing_from_effect.load(Ordering::Relaxed);
        if self.glowing.load(Ordering::Relaxed) != glowing {
            self.glowing.store(glowing, Ordering::Relaxed);
            self.set_flag(Flag::Glowing, glowing);
        }
    }

    /// Sets whether the entity is on fire for visual and damage purposes. This is separate from `fire_ticks` which tracks the damage aspect of being on fire.
    pub fn set_on_fire(&self, on_fire: bool) {
        if self.has_visual_fire.load(Ordering::Relaxed) != on_fire {
            self.has_visual_fire.store(on_fire, Ordering::Relaxed);
            self.set_flag(Flag::OnFire, on_fire);
        }
    }

    #[must_use]
    pub fn get_y(&self, height_fraction: f64) -> f64 {
        f64::from(self.entity_dimension.load().height).mul_add(height_fraction, self.pos.load().y)
    }

    #[must_use]
    pub fn is_on_fire(&self) -> bool {
        // The synced flag only counts on the client.
        !self.is_fire_immune() && self.fire_ticks.load(Ordering::Relaxed) > 0
    }

    pub fn get_horizontal_facing(&self) -> HorizontalFacing {
        let yaw = self.yaw.load();
        // Use vanilla's formula: floor(angle / 90.0 + 0.5) & 3
        let quarter_turns = ((yaw / 90.0) + 0.5).floor() as i32 & 3;
        match quarter_turns {
            0 => HorizontalFacing::South,
            1 => HorizontalFacing::West,
            2 => HorizontalFacing::North,
            _ => HorizontalFacing::East,
        }
    }

    fn rotation_segment(yaw: f32) -> u8 {
        // SegmentedAnglePrecision rounds the f32 product toward positive infinity on ties.
        let turns = yaw * (16.0 / 360.0);
        ((f64::from(turns) + 0.5).floor() as i32 & 15) as u8
    }

    pub fn get_rotation_16(&self) -> u8 {
        Self::rotation_segment(self.yaw.load())
    }

    pub fn get_flipped_rotation_16(&self) -> u8 {
        Self::rotation_segment(self.yaw.load() + 180.0)
    }

    pub fn get_facing(&self) -> Facing {
        let pitch = self.pitch.load().to_radians();
        let yaw = -self.yaw.load().to_radians();

        let (sin_p, cos_p) = pitch.sin_cos();
        let (sin_y, cos_y) = yaw.sin_cos();

        let x = sin_y * cos_p;
        let y = -sin_p;
        let z = cos_y * cos_p;

        let ax = x.abs();
        let ay = y.abs();
        let az = z.abs();

        if ax > ay && ax > az {
            if x > 0.0 { Facing::East } else { Facing::West }
        } else if ay > ax && ay > az {
            if y > 0.0 { Facing::Up } else { Facing::Down }
        } else if z > 0.0 {
            Facing::South
        } else {
            Facing::North
        }
    }

    pub fn get_entity_facing_order(&self) -> [Facing; 6] {
        let pitch = self.pitch.load().to_radians();
        let yaw = -self.yaw.load().to_radians();

        // Direction.orderedByNearest uses the vanilla table, including exact cardinal zeros.
        let sin_p = pumpkin_util::math::sin(pitch);
        let cos_p = pumpkin_util::math::cos(pitch);
        let sin_y = pumpkin_util::math::sin(yaw);
        let cos_y = pumpkin_util::math::cos(yaw);

        let east_west = if sin_y > 0.0 {
            Facing::East
        } else {
            Facing::West
        };
        let up_down = if sin_p < 0.0 {
            Facing::Up
        } else {
            Facing::Down
        };
        let south_north = if cos_y > 0.0 {
            Facing::South
        } else {
            Facing::North
        };

        let x_axis = sin_y.abs();
        let y_axis = sin_p.abs();
        let z_axis = cos_y.abs();
        let x_weight = x_axis * cos_p;
        let z_weight = z_axis * cos_p;

        let (first, second, third) = if x_axis > z_axis {
            if y_axis > x_weight {
                (up_down, east_west, south_north)
            } else if z_weight > y_axis {
                (east_west, south_north, up_down)
            } else {
                (east_west, up_down, south_north)
            }
        } else if y_axis > z_weight {
            (up_down, south_north, east_west)
        } else if x_weight > y_axis {
            (south_north, east_west, up_down)
        } else {
            (south_north, up_down, east_west)
        };

        [
            first,
            second,
            third,
            third.opposite(),
            second.opposite(),
            first.opposite(),
        ]
    }

    pub fn set_sprinting(&self, sprinting: bool) {
        //assert!(self.sprinting.load(Relaxed) != sprinting);
        self.sprinting.store(sprinting, Relaxed);
        self.set_flag(Flag::Sprinting, sprinting);
    }

    pub fn is_sprinting(&self) -> bool {
        self.sprinting.load(Ordering::Relaxed)
    }
    pub fn set_fall_flying(&self, fall_flying: bool) {
        self.fall_flying.store(fall_flying, Relaxed);
        self.set_flag(Flag::FallFlying, fall_flying);
    }

    /// Vanilla `stopFallFlying`: always resends the flag, so a client that predicted gliding is corrected
    pub fn stop_fall_flying(&self) {
        let mask = 1i8 << Flag::FallFlying as u8;
        self.set_synced_data(
            tracked_data::entity::DATA_SHARED_FLAGS_ID,
            self.flags.load(Relaxed) | mask,
        );
        self.set_fall_flying(false);
    }
    pub fn is_fall_flying(&self) -> bool {
        self.fall_flying.load(Ordering::Relaxed)
    }

    fn set_flag(&self, flag: Flag, value: bool) {
        let index = flag as u8;
        let mask = (1i8).wrapping_shl(index as u32);
        let new_je_flags = if value {
            self.flags.fetch_or(mask, Ordering::Relaxed) | mask
        } else {
            self.flags.fetch_and(!mask, Ordering::Relaxed) & !mask
        };

        self.set_synced_data(tracked_data::entity::DATA_SHARED_FLAGS_ID, new_je_flags);

        if let Some(bedrock_flag) = flag.to_bedrock() {
            self.set_bedrock_flag(bedrock_flag, value);
        }
    }

    /// Sets an actor flag only Bedrock has and sends the flag words to Bedrock viewers.
    pub fn set_bedrock_flag(&self, bedrock_flag: u32, value: bool) {
        self.init_bedrock_flags();
        let (key, index) = if bedrock_flag >= 64 {
            (entity_data_key::FLAGS_TWO, (bedrock_flag - 64) as u8)
        } else {
            (entity_data_key::FLAGS, bedrock_flag as u8)
        };

        if value {
            let mask = 1i64 << index;
            if key == entity_data_key::FLAGS {
                self.bedrock_flags.fetch_or(mask, Ordering::Relaxed);
            } else {
                self.bedrock_flags_two.fetch_or(mask, Ordering::Relaxed);
            }
        } else {
            let mask = !(1i64 << index);
            if key == entity_data_key::FLAGS {
                self.bedrock_flags.fetch_and(mask, Ordering::Relaxed);
            } else {
                self.bedrock_flags_two.fetch_and(mask, Ordering::Relaxed);
            }
        }

        let world = self.world.load();
        let chunk_pos = self.chunk_pos.load();
        let raw_words = || {
            [
                self.bedrock_flags.load(Relaxed),
                self.bedrock_flags_two.load(Relaxed),
            ]
        };
        let sent = raw_words();
        let mut metadata = SyncedActorDataList::new();
        metadata.set(
            entity_data_key::FLAGS,
            MetadataValue::Int64(self.with_derived_flags(sent[0])),
        );
        metadata.set(entity_data_key::FLAGS_TWO, MetadataValue::Int64(sent[1]));
        let packet = CSetActorData {
            target_runtime_id: VarULong(self.entity_id as u64),
            actor_data: metadata,
            synced_properties: PropertySyncData {
                int_entries_list: std::collections::HashMap::new(),
                float_entries_list: std::collections::HashMap::new(),
            },
            tick: VarULong(0),
        };
        if self.entity_type == &EntityType::WARDEN {
            self.send_bedrock_actor_data(&packet.actor_data);
        } else {
            world.broadcast_to_chunk_bedrock(chunk_pos, &packet);
            // A nested update may have landed first. Mob equipment and species flags
            // are composed by the tracker, outside the caller's locks.
            if !self.is_removed()
                && (sent != raw_words()
                    || world
                        .entity_tracker
                        .get_tracked_entity(self.entity_id)
                        .is_some_and(|tracked| {
                            tracked.has_bedrock_watchers() && tracked.entity.get_mob().is_some()
                        }))
            {
                self.bedrock_flags_dirty.store(true, Ordering::Release);
            }
        }
    }

    /// Plays sound at this entity's position with the entity's sound category
    pub fn play_sound(&self, sound: Sound) {
        self.world
            .load()
            .play_sound(sound, SoundCategory::Neutral, &self.pos.load());
    }

    pub fn set_synced_data<T: MetadataSerializer + Clone + Send + Sync + 'static>(
        &self,
        tracked: pumpkin_data::tracked_data::TrackedData,
        value: T,
    ) -> bool {
        // Sent by the tracker at end of tick, vanilla `sendDirtyEntityData`.
        self.synched_data.set(tracked, value)
    }

    /// Like [`Self::set_synced_data`], but sends the value again even when it is unchanged.
    pub fn set_synced_data_forced<T: MetadataSerializer + Clone + Send + Sync + 'static>(
        &self,
        tracked: pumpkin_data::tracked_data::TrackedData,
        value: T,
    ) {
        self.synched_data.set_forced(tracked, value);
    }

    pub fn send_bedrock_actor_data(&self, bedrock_meta: &SyncedActorDataList) {
        let world = self.world.load();

        if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id) {
            let self_bedrock = tracked
                .entity
                .get_player()
                .and_then(|p| match p.client.as_ref() {
                    ClientPlatform::Bedrock(client) => Some(client),
                    ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
                });
            if !tracked.has_bedrock_watchers() && self_bedrock.is_none() {
                return;
            }
            if let Some(warden) = tracked
                .entity
                .cast_any()
                .downcast_ref::<mob::warden::WardenEntity>()
            {
                warden.pending_metadata.send(&tracked, Some(bedrock_meta));
                return;
            }
            let packet = CSetActorData {
                target_runtime_id: VarULong(self.entity_id as u64),
                actor_data: SyncedActorDataList(bedrock_meta.0.clone()),
                synced_properties: PropertySyncData {
                    int_entries_list: std::collections::HashMap::new(),
                    float_entries_list: std::collections::HashMap::new(),
                },
                tick: VarULong(0),
            };
            tracked.send_to_tracking_players_bedrock(&packet, &world);
            if let Some(client) = self_bedrock
                && let Ok(packet_data) = client.serialize_packet(&packet)
            {
                client.try_enqueue_packet(packet_data);
            }
            return;
        }

        let players = world.players.load();
        let chunk_pos = self.chunk_pos.load();
        let mut bedrock_recipients = Vec::new();
        for player in players.iter() {
            if player
                .watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
            {
                bedrock_recipients.push(client);
            }
        }
        if bedrock_recipients.is_empty() {
            return;
        }

        let packet = CSetActorData {
            target_runtime_id: VarULong(self.entity_id as u64),
            actor_data: SyncedActorDataList(bedrock_meta.0.clone()),
            synced_properties: PropertySyncData {
                int_entries_list: std::collections::HashMap::new(),
                float_entries_list: std::collections::HashMap::new(),
            },
            tick: VarULong(0),
        };
        for recipient in bedrock_recipients {
            if let Ok(packet_data) = recipient.serialize_packet(&packet) {
                recipient.try_enqueue_packet(packet_data);
            }
        }
    }

    fn send_bedrock_flags(
        &self,
        world: &Arc<World>,
        revision: u64,
        mob_metadata: impl Fn() -> Option<mob::MobMetadata>,
    ) {
        self.send_bedrock_flag_words(world, revision, || self.bedrock_flag_words(mob_metadata()));
    }

    fn bedrock_flag_words(&self, metadata: Option<mob::MobMetadata>) -> [i64; 2] {
        let [primary, secondary] =
            metadata.map_or([0; 2], |metadata| metadata.bedrock_flag_words());
        [
            self.bedrock_flag_word() | primary,
            self.bedrock_flags_two.load(Relaxed) | secondary,
        ]
    }

    fn send_bedrock_flag_words(
        &self,
        world: &Arc<World>,
        revision: u64,
        flag_words: impl Fn() -> [i64; 2],
    ) {
        for _ in 0..2 {
            if self.is_removed() {
                return;
            }
            if self.riding_revision() != revision {
                self.bedrock_flags_dirty.store(true, Ordering::Release);
                return;
            }
            let recipients = self.bedrock_metadata_recipients(world);
            if recipients.is_empty() {
                return;
            }
            let [primary, secondary] = flag_words();
            let mut actor_data = SyncedActorDataList::new();
            actor_data.set(entity_data_key::FLAGS, MetadataValue::Int64(primary));
            actor_data.set(entity_data_key::FLAGS_TWO, MetadataValue::Int64(secondary));
            let changed = std::cell::Cell::new(false);
            self.send_guarded_bedrock_actor_data_to(world, &recipients, actor_data, || {
                let current = flag_words();
                let vehicle = self
                    .vehicle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.is_removed() || self.riding_revision() != revision {
                    self.bedrock_flags_dirty
                        .store(!self.is_removed(), Ordering::Release);
                    return None;
                }
                if current != [primary, secondary] {
                    changed.set(true);
                    return None;
                }
                Some(vehicle)
            });
            // A leash broadcast can overtake this packet after its final validation.
            if self.is_removed() || (!changed.get() && flag_words() == [primary, secondary]) {
                return;
            }
        }
        // A listener can change flags on every send. Retry on the next tracker tick
        // after the immediate retry, without growing the synchronous callback chain.
        if !self.is_removed() {
            self.bedrock_flags_dirty.store(true, Ordering::Release);
        }
    }

    pub(crate) fn flush_bedrock_flags(&self, rider: &dyn EntityBase) {
        if self.leash_dirty.swap(false, Ordering::AcqRel) && !self.is_removed() {
            self.publish_leash(
                self.get_leash_holder()
                    .map_or(-1, |h| h.get_entity().entity_id),
            );
        }
        if self.bedrock_flags_dirty.load(Relaxed)
            && self.bedrock_flags_dirty.swap(false, Ordering::AcqRel)
        {
            self.send_bedrock_riding_flags(rider, self.riding_revision());
        }
    }

    fn send_bedrock_riding_flags(&self, rider: &dyn EntityBase, revision: u64) {
        let world = self.world.load_full();
        self.send_bedrock_flags(&world, revision, || {
            rider.get_mob().and_then(mob::Mob::mob_metadata)
        });
    }

    pub(super) fn send_bedrock_age_metadata(
        &self,
        is_baby: bool,
        mob_metadata: impl Fn() -> Option<mob::MobMetadata>,
    ) {
        // Age owns scale here. Other metadata has its own publisher and can change in a callback.
        let scale = || {
            mob_metadata()
                .and_then(|metadata| metadata.bedrock_scale())
                .unwrap_or_else(|| if self.age.load(Relaxed) < 0 { 0.5 } else { 1.0 })
        };
        let sent_scale = scale();
        let mut data = SyncedActorDataList::new();
        data.set(entity_data_key::SCALE, MetadataValue::Float(sent_scale));
        let world = self.world.load_full();
        self.send_guarded_bedrock_actor_data(&world, data, || {
            (!self.is_removed()
                && (self.age.load(Relaxed) < 0) == is_baby
                && scale().to_bits() == sent_scale.to_bits())
            .then_some(())
        });
        if (self.age.load(Relaxed) < 0) == is_baby {
            self.send_bedrock_flags(&world, self.riding_revision(), mob_metadata);
        }
    }

    fn send_bedrock_pose(&self, world: &Arc<World>, pose: EntityPose) {
        if self.entity_type == &EntityType::WARDEN {
            let mut data = SyncedActorDataList::new();
            mob::warden::set_bedrock_pose(self, pose, &mut data);
            data.set(entity_data_key::POSE_INDEX, MetadataValue::Int(pose as i32));
            let dimensions = self.entity_dimension.load();
            data.set(
                entity_data_key::WIDTH,
                MetadataValue::Float(dimensions.width),
            );
            data.set(
                entity_data_key::HEIGHT,
                MetadataValue::Float(dimensions.height),
            );
            self.send_bedrock_actor_data(&data);
            return;
        }
        // Size can change independently of the pose in an outgoing packet observer.
        self.send_bedrock_dimensions(world, self.entity_dimension.load());
        let mut data = SyncedActorDataList::new();
        data.set(entity_data_key::POSE_INDEX, MetadataValue::Int(pose as i32));
        self.send_guarded_bedrock_actor_data(world, data, || {
            (!self.is_removed() && self.pose.load() == pose).then_some(())
        });
    }

    fn send_bedrock_dimensions(&self, world: &Arc<World>, dimensions: EntityDimensions) {
        let mut data = SyncedActorDataList::new();
        data.set(
            entity_data_key::WIDTH,
            MetadataValue::Float(dimensions.width),
        );
        data.set(
            entity_data_key::HEIGHT,
            MetadataValue::Float(dimensions.height),
        );
        self.send_guarded_bedrock_actor_data(world, data, || {
            (!self.is_removed() && self.entity_dimension.load() == dimensions).then_some(())
        });
    }

    fn send_guarded_bedrock_actor_data<T>(
        &self,
        world: &Arc<World>,
        actor_data: SyncedActorDataList,
        lock_if_current: impl Fn() -> Option<T>,
    ) {
        let recipients = self.bedrock_metadata_recipients(world);
        self.send_guarded_bedrock_actor_data_to(world, &recipients, actor_data, lock_if_current);
    }

    fn bedrock_metadata_recipients(&self, world: &Arc<World>) -> Vec<BedrockMetadataRecipient> {
        world
            .entity_tracker
            .get_tracked_entity(self.entity_id)
            .map_or_else(
                || {
                    let chunk = self.chunk_pos.load();
                    world
                        .players
                        .load()
                        .iter()
                        .filter(|player| {
                            player.client.bedrock().is_some()
                                && player
                                    .watched_section
                                    .load()
                                    .is_within_distance(chunk.x, chunk.y)
                        })
                        .map(|player| BedrockMetadataRecipient {
                            player: player.clone(),
                            pairing: None,
                        })
                        .collect()
                },
                |tracked| {
                    let mut recipients = tracked
                        .bedrock_viewer_sessions()
                        .map(|(player, session)| BedrockMetadataRecipient {
                            player,
                            pairing: Some((tracked.clone(), session)),
                        })
                        .collect::<Vec<_>>();
                    if self.entity_type == &EntityType::PLAYER
                        && let Some(player) = world.get_player_by_id(self.entity_id)
                        && player.client.bedrock().is_some()
                    {
                        recipients.push(BedrockMetadataRecipient {
                            player,
                            pairing: None,
                        });
                    }
                    recipients
                },
            )
    }

    fn send_guarded_bedrock_actor_data_to<T>(
        &self,
        world: &Arc<World>,
        recipients: &[BedrockMetadataRecipient],
        actor_data: SyncedActorDataList,
        lock_if_current: impl Fn() -> Option<T>,
    ) {
        if recipients.is_empty() {
            return;
        }
        let packet = CSetActorData {
            target_runtime_id: VarULong(self.entity_id as u64),
            actor_data,
            synced_properties: PropertySyncData {
                int_entries_list: std::collections::HashMap::new(),
                float_entries_list: std::collections::HashMap::new(),
            },
            tick: VarULong(0),
        };
        for recipient in recipients {
            self.send_guarded_bedrock_actor_data_packet(world, &recipient.player, &packet, || {
                let actor = lock_if_current()?;
                let pairing = match &recipient.pairing {
                    Some((tracked, session)) => Some(tracked.lock_pairing_session(*session)?),
                    None => None,
                };
                Some((actor, pairing))
            });
        }
    }

    fn send_guarded_bedrock_actor_data_packet<T>(
        &self,
        world: &World,
        recipient: &Player,
        packet: &CSetActorData,
        lock_if_current: impl Fn() -> Option<T>,
    ) {
        if let Some(client) = recipient.client.bedrock()
            && let Ok(data) = client.serialize_packet(packet)
        {
            let protocol = client.protocol_version.load(Relaxed);
            let protocol = if protocol == 0 {
                pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL
            } else {
                protocol
            };
            client.try_enqueue_packet_data_if(
                data,
                CSetActorData::PACKET_ID,
                |payload| {
                    packet.actor_data.0.keys().any(|&key| {
                        CSetActorData::updates_key(payload, packet.target_runtime_id, protocol, key)
                            .unwrap_or(false)
                    })
                },
                || {
                    // Observers have returned. Keep the check and queue insertion
                    // ordered with other metadata publishers for this entity.
                    let enqueue = self
                        .bedrock_metadata_enqueue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let guard = lock_if_current()?;
                    (std::ptr::eq(self.world.load().as_ref(), world)
                        && std::ptr::eq(recipient.world().as_ref(), world))
                    .then_some((enqueue, guard))
                },
            );
        }
    }

    fn send_java_metadata_packet(&self, world: &World, packet: &CSetEntityMetadata) {
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id) {
            tracked.send_to_tracking_players(packet, world);
            if let Some(player) = tracked.entity.get_player() {
                player.try_send_client_packet(packet);
            } else if self.entity_type == &EntityType::PLAYER
                && let Some(player) = world.get_player_by_id(self.entity_id)
            {
                player.try_send_client_packet(packet);
            }
        } else {
            let players = world.players.load();
            let chunk_pos = self.chunk_pos.load();
            World::broadcast_java_players(
                packet,
                players.iter().filter(|player| {
                    player.entity_id() == self.entity_id
                        || player
                            .watched_section
                            .load()
                            .is_within_distance(chunk_pos.x, chunk_pos.y)
                }),
            );
        }
    }

    /// Sends the given metadata entries to this entity's viewers, and the matching
    /// actor data to the Bedrock ones when `bedrock_meta` is given.
    pub fn send_meta_data<T: MetadataSerializer>(
        &self,
        meta: &[Metadata<T>],
        bedrock_meta: Option<&SyncedActorDataList>,
    ) {
        let world = self.world.load();
        let version = CURRENT_MC_VERSION;
        let mut buf = Vec::new();
        for m in meta {
            let _ = m.write(&mut buf, &version);
        }
        if !buf.is_empty() {
            buf.put_u8(255);
            let packet = CSetEntityMetadata::new(self.entity_id.into(), buf.into());
            self.send_java_metadata_packet(&world, &packet);
        }

        if let Some(bedrock_meta) = bedrock_meta {
            self.send_bedrock_actor_data(bedrock_meta);
        }
    }

    /// Sends the synced values that changed since the last call to this entity's
    /// viewers, and does nothing when none did.
    pub fn send_dirty_entity_data(&self) {
        if !self.synched_data.is_dirty() {
            return;
        }

        let world = self.world.load();

        // Unwatched, skip the player scan.
        if self.entity_type != &EntityType::PLAYER
            && world
                .entity_tracker
                .get_tracked_entity(self.entity_id)
                .is_some_and(|tracked| !tracked.has_viewers())
        {
            self.synched_data.clear_dirty();
            return;
        }

        let version = CURRENT_MC_VERSION;
        if let Some(buf) = self.synched_data.pack_dirty_for_version(&version) {
            let packet = CSetEntityMetadata::new(self.entity_id.into(), buf);
            self.send_java_metadata_packet(&world, &packet);
        }
        self.synched_data.clear_dirty();
    }

    /// Resends every non-default synced value of this entity to its viewers, the entity
    /// itself included when it is a player.
    ///
    /// Clients discard the entity data they cached whenever the entity is re-created on
    /// their side (a respawn or a dimension change re-creates the local player, and a
    /// spawn packet resets the entity for everyone else), so the values have to be pushed
    /// again even though nothing became dirty on our side.
    pub fn refresh_synced_data(&self) {
        let world = self.world.load();
        let version = CURRENT_MC_VERSION;
        if let Some(buf) = self
            .synched_data
            .get_non_default_values_for_version(&version)
        {
            let packet = CSetEntityMetadata::new(self.entity_id.into(), buf);
            self.send_java_metadata_packet(&world, &packet);
        }
        self.synched_data.clear_dirty();
    }

    pub fn set_pose(&self, pose: EntityPose) {
        self.set_pose_if(pose, || true);
    }

    fn set_pose_if(&self, pose: EntityPose, may_apply: impl FnOnce() -> bool) -> bool {
        if self.pose.load() == pose {
            return may_apply();
        }

        if !self.allow_pose_change(pose) || !may_apply() {
            return false;
        }

        let world = self.world.load_full();
        self.pose.store(pose);
        self.sync_pose(pose);
        self.send_bedrock_pose(&world, pose);
        true
    }

    fn allow_pose_change(&self, pose: EntityPose) -> bool {
        let mut pose_event =
            crate::plugin::api::events::entity::entity_pose_change::EntityPoseChangeEvent::new(
                self.entity_id,
                (pose as u8).to_string(),
            );
        if let Some(server) = self.world.load().server.upgrade() {
            pose_event = server.plugin_manager.fire_blocking(&server, pose_event);
        }
        !pose_event.cancelled
    }

    fn sync_pose(&self, pose: EntityPose) {
        self.refresh_dimensions_state(true);
        self.set_synced_data(tracked_data::entity::DATA_POSE, VarInt(pose as i32));
    }

    /// Vanilla `getDefaultDimensions` changed, e.g. a baby growing up.
    pub fn set_default_dimensions(&self, dimensions: EntityDimensions) {
        self.default_dimensions.store(Some(dimensions));
        self.refresh_dimensions();
    }

    /// Vanilla `LivingEntity.getHitbox`: the bounding box, with the bottom clipped
    /// to the vehicle seat when riding.
    #[must_use]
    pub fn get_hitbox(&self) -> BoundingBox {
        let aabb = self.bounding_box.load();
        let Some(vehicle) = self.get_vehicle() else {
            return aabb;
        };
        vehicle
            .passenger_riding_position(self)
            .map_or(aabb, |seat| aabb.with_min_y(seat.y.max(aabb.min.y)))
    }

    /// Vanilla `refreshDimensions`: size and bounding box for the current pose.
    pub fn refresh_dimensions(&self) {
        let world = self.world.load_full();
        let dimensions = self.refresh_dimensions_state(true);
        self.send_bedrock_dimensions(&world, dimensions);
    }

    pub(crate) fn refresh_dimensions_without_relocation(&self) {
        let world = self.world.load_full();
        let dimensions = self.refresh_dimensions_state(false);
        self.send_bedrock_dimensions(&world, dimensions);
    }

    fn refresh_dimensions_state(&self, relocate: bool) -> EntityDimensions {
        let dimensions = self.get_dimensions(self.pose.load());
        let old = self.entity_dimension.swap(dimensions);
        // Vanilla `reapplyPosition`: the box is rebuilt even at the same size
        self.bounding_box
            .store(self.current_bounding_box(self.pos.load(), &dimensions));
        if relocate
            && !self.first_tick.load(Ordering::Relaxed)
            && !self.no_physics.load(Ordering::Relaxed)
            && dimensions.width <= 4.0
            && dimensions.height <= 4.0
            && (dimensions.width > old.width || dimensions.height > old.height)
            && self.entity_type != &EntityType::PLAYER
        {
            self.fudge_position_after_size_change(old);
        }
        dimensions
    }

    /// Vanilla `fudgePositionAfterSizeChange`: a grown entity moves to the closest free spot.
    pub fn fudge_position_after_size_change(&self, previous: EntityDimensions) -> bool {
        // The full entity, so block collisions see its context (powder snow, ...)
        let Some(this) = self.world.load().get_entity_by_id(self.entity_id) else {
            return false;
        };
        // Vanilla `AbstractCubeMob.refreshDimensions`: cubes grow in place.
        if this
            .get_mob()
            .is_some_and(|mob| mob.as_cube_mob().is_some())
        {
            return false;
        }
        self.fudge_position_after_size_change_of(this.as_ref(), previous)
    }

    /// `fudge_position_after_size_change` for a caller that already holds the full entity.
    pub fn fudge_position_after_size_change_of(
        &self,
        this: &dyn EntityBase,
        previous: EntityDimensions,
    ) -> bool {
        let world = self.world.load();
        let new = self.get_dimensions(self.pose.load());
        let previous_height = f64::from(previous.height);
        let (new_width, new_height) = (f64::from(new.width), f64::from(new.height));
        let old_center = self.pos.load().add_raw(0.0, previous_height / 2.0, 0.0);
        let width_delta = f64::from((new.width - previous.width).max(0.0)) + 1.0E-6;
        let height_delta = f64::from((new.height - previous.height).max(0.0)) + 1.0E-6;
        if let Some(free) = world.find_free_position(
            this,
            &BoundingBox::of_size(old_center, width_delta, height_delta, width_delta),
            old_center,
            Vector3::new(new_width, new_height, new_width),
        ) {
            self.set_pos(free.add_raw(0.0, -new_height / 2.0, 0.0));
            return true;
        }
        // Grown both ways: free space for the new width at the old height
        if new.width > previous.width
            && new.height > previous.height
            && let Some(free) = world.find_free_position(
                this,
                &BoundingBox::of_size(old_center, width_delta, 1.0E-6, width_delta),
                old_center,
                Vector3::new(new_width, previous_height, new_width),
            )
        {
            self.set_pos(free.add_raw(0.0, -previous_height / 2.0 + 1.0E-6, 0.0));
            return true;
        }
        false
    }

    /// Vanilla `Entity.fireImmune`: the entity type.
    pub fn is_fire_immune(&self) -> bool {
        self.entity_type.fire_immune || self.fire_immune.load(Ordering::Relaxed)
    }

    /// Vanilla `Entity.isInvulnerableToBase`. Driven by the damage type tags, so datapacks
    /// decide what bypasses invulnerability or counts as fire and fall damage.
    /// `cause` is the attacker (vanilla `DamageSource.getEntity`).
    pub fn is_invulnerable_to(
        &self,
        damage_type: &DamageType,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let bypasses = damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY);
        let creative_cause = cause
            .and_then(EntityBase::get_player)
            .is_some_and(Player::is_creative);

        self.removed.load(Ordering::SeqCst)
            || (self.invulnerable.load(Ordering::Relaxed) && !bypasses && !creative_cause)
            || (damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_FIRE) && self.is_fire_immune())
            || (damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_FALL)
                && self
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_FALL_DAMAGE_IMMUNE))
            // Plugin immunities, which never block damage that bypasses invulnerability.
            || (!bypasses
                && self
                    .damage_immunities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains(damage_type))
    }

    /// Sets if the entity is invulnerable to a specific damage type
    pub fn set_damage_immunity(&self, damage_type: DamageType, immune: bool) {
        let mut immunities = self
            .damage_immunities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if immune {
            if !immunities.contains(&damage_type) {
                immunities.push(damage_type);
            }
        } else {
            // retain is cleaner than finding index and removing
            immunities.retain(|dt| dt != &damage_type);
        }
    }

    /// Sets if the entity is invulnerable to all damage types (except `GENERIC_KILL` and `OUT_OF_WORLD`)
    pub fn set_invulnerable(&self, invulnerable: bool) {
        self.invulnerable.store(invulnerable, Relaxed);
    }

    pub fn check_block_collision(entity: &dyn EntityBase, server: &Server) {
        let aabb = entity.get_entity().bounding_box.load();
        let blockpos = BlockPos::new(
            (aabb.min.x + 0.001).floor() as i32,
            (aabb.min.y + 0.001).floor() as i32,
            (aabb.min.z + 0.001).floor() as i32,
        );
        let blockpos1 = BlockPos::new(
            (aabb.max.x - 0.001).floor() as i32,
            (aabb.max.y - 0.001).floor() as i32,
            (aabb.max.z - 0.001).floor() as i32,
        );
        let world = entity.get_entity().world.load();

        for x in blockpos.0.x..=blockpos1.0.x {
            for y in blockpos.0.y..=blockpos1.0.y {
                for z in blockpos.0.z..=blockpos1.0.z {
                    let pos = BlockPos::new(x, y, z);
                    let (block, state) = world.get_block_and_state(&pos);
                    let block_outlines = state.get_block_outline_shapes_at(&pos);

                    if state.outline_shapes.is_empty() {
                        world
                            .block_registry
                            .on_entity_collision(block, &world, entity, &pos, state, server);
                        let fluid = world.get_fluid(&pos);
                        world
                            .block_registry
                            .on_entity_collision_fluid(fluid, entity);
                        continue;
                    }
                    for outline in block_outlines {
                        let outline_aabb = outline.at_pos(pos);
                        if outline_aabb.intersects(&aabb) {
                            world
                                .block_registry
                                .on_entity_collision(block, &world, entity, &pos, state, server);
                            let fluid = world.get_fluid(&pos);
                            world
                                .block_registry
                                .on_entity_collision_fluid(fluid, entity);
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Fires `EntityTeleportEvent`, then teleports to the position the plugins left.
    /// Returns that position, or `None` if a plugin cancelled it or the move to
    /// another world failed.
    pub fn teleport_with_event(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        self.teleport_adjusted(position, yaw, pitch, world, cause, std::convert::identity)
            .map(|(position, _)| position)
    }

    fn teleport_adjusted(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
        cause: TeleportCause,
        adjust: impl FnOnce(Vector3<f64>) -> Vector3<f64>,
    ) -> Option<(Vector3<f64>, Teleported)> {
        let source = self.world.load_full();
        let revision = self.teleport_revision();
        let passengers = (!Arc::ptr_eq(&source, world)).then(|| self.passenger_teleports());
        let position = adjust(self.teleport_event_destination(position, cause)?);
        let transition = TeleportTransition::absolute(world.clone(), position, yaw, pitch);
        let moved =
            self.direct_transfer(&source, &transition, cause, revision, passengers.as_ref())?;
        Some((position, moved))
    }

    // A portal computes passenger offsets from the entire original ride.
    // Independent moves survive a dismount but yield to a new seat.
    fn teleport_ride_guard(&self, cause: TeleportCause) -> impl Fn() -> bool + '_ {
        let portal = matches!(
            cause,
            TeleportCause::NetherPortal | TeleportCause::EndPortal | TeleportCause::EndGateway
        );
        let revision = self.riding_revision();
        let request = self.teleport_revision();
        let ancestors = portal.then(|| {
            self.vehicle_chain()
                .map(|carrier| {
                    let revision = carrier.get_entity().riding_revision();
                    let teleport = carrier.get_entity().teleport_revision();
                    (carrier, revision, teleport)
                })
                .collect::<Vec<_>>()
        });
        move || {
            let Some(chain) = &ancestors else {
                return self.independent_ride_current(revision);
            };
            self.riding_revision() == revision
                && self.teleport_revision() == request
                && chain.iter().all(|(carrier, expected, teleport)| {
                    carrier.get_entity().riding_revision() == *expected
                        && carrier.get_entity().teleport_revision() == *teleport
                })
        }
    }

    fn teleport_event_destination(
        &self,
        position: Vector3<f64>,
        cause: TeleportCause,
    ) -> Option<Vector3<f64>> {
        let current = self.teleport_ride_guard(cause);
        self.fire_teleport_event(position).filter(|_| current())
    }

    /// Fires `EntityTeleportEvent` for a move to `position`. Returns the position the
    /// plugins left, or `None` if a plugin cancelled it.
    pub fn fire_teleport_event(&self, mut position: Vector3<f64>) -> Option<Vector3<f64>> {
        if let Some(server) = self.world.load().server.upgrade()
            && server.plugin_manager.has_handlers::<EntityTeleportEvent>()
        {
            let event = server.plugin_manager.fire_blocking(
                &server,
                EntityTeleportEvent::new(self.entity_id, self.pos.load(), position),
            );
            if event.cancelled {
                return None;
            }
            if !event.to_position.is_finite() {
                tracing::warn!(
                    "Plugin teleported entity {} to a non-finite position",
                    self.entity_id
                );
                return None;
            }
            position = event.to_position;
        }
        Some(position)
    }

    pub fn teleport(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
    ) {
        self.teleport_and_return(position, yaw, pitch, world, TeleportCause::Unknown);
    }

    /// Teleports the entity without firing an event, like vanilla `Entity.teleport`.
    /// Returns `None` where vanilla returns `null`: the move to another world failed.
    /// A player riding along gets `cause` for its own teleport.
    pub fn teleport_and_return(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        world: &Arc<World>,
        cause: TeleportCause,
    ) -> Option<Teleported> {
        let source = self.world.load_full();
        let transition = TeleportTransition::absolute(world.clone(), position, yaw, pitch);
        if !Arc::ptr_eq(&source, world) {
            return self.direct_transfer(
                &source,
                &transition,
                cause,
                self.teleport_revision(),
                Some(&self.passenger_teleports()),
            );
        }
        // Eventless local callers finish entity-specific work synchronously.
        if cause == TeleportCause::Plugin && !world.permits_plugin_teleport(position) {
            return None;
        }
        self.invalidate_pending_teleports();
        self.teleport_within_world(&transition, cause);
        Some(Teleported::WithinWorld)
    }

    fn teleport_within_world(&self, transition: &TeleportTransition, cause: TeleportCause) {
        let world = &transition.new_world;
        let position = transition.position;
        let yaw = transition.yaw;
        let pitch = transition.pitch;
        if cause == TeleportCause::EndGateway && self.entity_type == &EntityType::ENDER_PEARL {
            self.set_velocity(Vector3::default());
        } else if cause == TeleportCause::NetherPortal {
            self.velocity
                .store(self.nether_portal_velocity(self.known_movement(), yaw));
        }
        self.portal_epoch.fetch_add(1, Ordering::AcqRel);
        self.cancel_gateway();
        let mut movement_history = self.vehicle_movements.as_ref().map(|history| {
            history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let teleport_epoch = movement_history.as_mut().map(|history| {
            history.pending.clear();
            history.teleport_revision = history.teleport_revision.wrapping_add(1);
            self.last_pos.store(position);
            history.teleport_revision
        });
        self.apply_teleport_transform(position, yaw, pitch);
        // Vanilla `ClientboundEntityPositionSyncPacket.of`: the tracking position, which
        // for a hanging entity is its block.
        let sent_position = world
            .get_entity_by_id(self.entity_id)
            .map_or(position, |entity| entity.tracking_position());
        self.last_sent_pos.store(sent_position);
        let chunk_pos = self.chunk_pos.load();
        let packet = CEntityPositionSync::new(
            self.entity_id.into(),
            sent_position,
            self.velocity.load(),
            yaw.unwrap_or(self.yaw.load()),
            pitch.unwrap_or(self.pitch.load()),
            self.head_yaw.load(),
            self.on_ground.load(Ordering::SeqCst),
        );
        drop(movement_history);
        if let Some(teleport_epoch) = teleport_epoch {
            self.broadcast_vehicle_teleport(world, chunk_pos, &packet, teleport_epoch);
        } else {
            world.broadcast_to_chunk(chunk_pos, &packet);
        }
    }

    // PositionMoveRotation.calculateAbsolute rotates the incoming motion by old yaw minus new.
    fn nether_portal_velocity(&self, movement: Vector3<f64>, yaw: Option<f32>) -> Vector3<f64> {
        yaw.map_or(movement, |yaw| {
            y_rot(movement, (self.yaw.load() - yaw).to_radians())
        })
    }

    fn apply_teleport_transform(
        &self,
        position: Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) {
        // Update server-side position and bounding box
        self.set_pos(position);
        let position = self.pos.load();
        if let Some(yaw) = yaw {
            self.yaw.store(yaw);
            self.head_yaw.store(yaw);
        }
        if let Some(pitch) = pitch {
            self.set_pitch(pitch);
        }
        // Update cache so we don't send rubberbanding deltas
        self.last_sent_pos.store(position);
        // TODO: use `pumpkin_util::math::pack_degrees`.
        if let Some(yaw) = yaw {
            self.last_sent_yaw
                .store((yaw * 256.0 / 360.0).rem_euclid(256.0) as u8, Relaxed);
            self.last_sent_head_yaw
                .store((yaw * 256.0 / 360.0).rem_euclid(256.0) as u8, Relaxed);
        }
        if let Some(pitch) = pitch {
            self.last_sent_pitch
                .store((pitch * 256.0 / 360.0).rem_euclid(256.0) as u8, Relaxed);
        }
    }

    fn broadcast_vehicle_teleport(
        &self,
        world: &World,
        chunk_pos: Vector2<i32>,
        packet: &CEntityPositionSync,
        teleport_epoch: u64,
    ) {
        let lock_if_current = || {
            let history = self.lock_vehicle_motion_if_current(teleport_epoch)?;
            (!self.is_removed()
                && self.pos.load() == packet.position
                && std::ptr::eq(self.world.load().as_ref(), world))
            .then_some(history)
        };
        let is_watching = |recipient: &Player| {
            std::ptr::eq(recipient.world().as_ref(), world)
                && recipient
                    .watched_section
                    .load()
                    .is_within_distance(chunk_pos.x, chunk_pos.y)
        };
        let Ok(data) = JavaClient::encode_packet(packet) else {
            return;
        };
        let mut invalidated = false;
        for recipient in world.players.load().iter().filter(|p| is_watching(p)) {
            if lock_if_current().is_none() {
                invalidated = true;
                break;
            }
            let Some(client) = recipient.client.java() else {
                continue;
            };
            let viewer_id = recipient.gameprofile.id;
            let sent = client.try_enqueue_entity_motion(
                packet,
                data.clone(),
                self,
                || {
                    let history = lock_if_current().or_else(|| {
                        invalidated = true;
                        None
                    })?;
                    is_watching(recipient).then_some(history)
                },
                move |tracked| {
                    if tracked.is_seen_by(&viewer_id) {
                        tracked.request_absolute_position();
                    }
                },
            );
            invalidated |= !sent
                && !client.is_closed()
                && world
                    .entity_tracker
                    .get_tracked_entity(self.entity_id)
                    .is_some_and(|tracked| tracked.is_seen_by(&recipient.gameprofile.id));
        }
        if (invalidated || lock_if_current().is_none())
            && let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id)
            && std::ptr::eq(tracked.entity.get_entity(), self)
        {
            tracked.request_absolute_position();
        }
    }

    fn direct_transfer(
        &self,
        source: &Arc<World>,
        transition: &TeleportTransition,
        cause: TeleportCause,
        revision: u64,
        passengers: Option<&PassengerTeleports>,
    ) -> Option<Teleported> {
        if !Arc::ptr_eq(&self.world.load(), source) {
            return None;
        }
        if cause == TeleportCause::Plugin {
            if Arc::ptr_eq(source, &transition.new_world) {
                if !source.permits_plugin_teleport(transition.position) {
                    return None;
                }
            } else if self.entity_type != &EntityType::PLAYER
                && source
                    .server
                    .upgrade()
                    .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
            {
                return None;
            }
        }
        // Never invalidate a newer request made inside EntityTeleportEvent.
        let request = self.claim_teleport(revision)?;
        self.resume_direct_transfer(source, transition, cause, request, passengers, None)
    }

    pub(crate) fn resume_direct_transfer(
        &self,
        source: &Arc<World>,
        transition: &TeleportTransition,
        cause: TeleportCause,
        request: u64,
        passengers: Option<&PassengerTeleports>,
        ticket: Option<&Arc<pumpkin_world::level::FetchTicket>>,
    ) -> Option<Teleported> {
        // A command owns the requested region, but a listener can choose another.
        // Keep the source ride intact until we own the approved destination.
        if cause == TeleportCause::Command
            && pumpkin_scheduler::RegionContext::current().is_some()
            && !transition
                .new_world
                .permits_plugin_teleport(transition.position)
        {
            source.retry_portal_teleport(
                self.entity_id,
                request,
                cause,
                crate::world::portal::PortalDestination::Retry {
                    transition: transition.clone(),
                    stage: crate::world::portal::RetryStage::Command(passengers.cloned()),
                    revision: self.riding_revision(),
                    epoch: self.portal_epoch.load(Ordering::Acquire),
                },
                ticket.cloned(),
            );
            return None;
        }
        if Arc::ptr_eq(source, &transition.new_world) {
            self.teleport_within_world(transition, cause);
            return Some(Teleported::WithinWorld);
        }
        self.transfer_to_world(
            source,
            transition,
            cause,
            TransferOrigin::Direct { request, ticket },
            passengers?,
        )
        .map(|moved| Teleported::ToWorld(moved.entity))
    }

    /// Vanilla `Entity.teleportCrossDimension`: clones this non-player entity into `dest_world`
    /// from NBT, marks the old instance removed with `RemovalReason::ChangedDimension`, and
    /// recursively transfers any passengers.
    fn transfer_to_world(
        &self,
        source_world: &Arc<World>,
        transition: &TeleportTransition,
        cause: TeleportCause,
        origin: TransferOrigin<'_>,
        passengers: &PassengerTeleports,
    ) -> Option<TransferredEntity> {
        self.transfer_admitted(
            source_world,
            &transition.new_world,
            transition.position,
            transition.portal_ticket,
            transition.yaw,
            transition.pitch,
            cause,
            origin,
            passengers,
            &mut rustc_hash::FxHashMap::default(),
        )
    }

    #[expect(clippy::too_many_lines, clippy::too_many_arguments)]
    fn transfer_admitted<'a>(
        &self,
        source_world: &Arc<World>,
        dest_world: &'a Arc<World>,
        position: Vector3<f64>,
        portal_ticket: Option<BlockPos>,
        yaw: Option<f32>,
        pitch: Option<f32>,
        cause: TeleportCause,
        origin: TransferOrigin<'_>,
        passenger_teleports: &PassengerTeleports,
        reservations: &mut rustc_hash::FxHashMap<uuid::Uuid, crate::world::VehicleReservation<'a>>,
    ) -> Option<TransferredEntity> {
        if self.is_removed()
            || self.entity_type == &EntityType::PLAYER
            || self.entity_type == &EntityType::ENDER_DRAGON
            || self.entity_type == &EntityType::FISHING_BOBBER
            || self.entity_type == &EntityType::LIGHTNING_BOLT
        {
            return None;
        }

        let old_arc = source_world.get_entity_by_id(self.entity_id)?;

        let ticket = match origin {
            TransferOrigin::Direct { ticket, .. }
            | TransferOrigin::Passenger { ticket, .. }
            | TransferOrigin::Approved { ticket, .. } => ticket,
        };
        let command_epoch = self.portal_epoch.load(Ordering::Acquire);
        let command_revision = self.riding_revision();
        let retry = || {
            if let TransferOrigin::Passenger { retry, .. } = origin {
                retry.set(true);
            } else if let TransferOrigin::Direct {
                request,
                ticket: Some(ticket),
            } = origin
            {
                source_world.retry_portal_teleport(
                    self.entity_id,
                    request,
                    cause,
                    crate::world::portal::PortalDestination::Retry {
                        stage: crate::world::portal::RetryStage::Command(Some(
                            passenger_teleports.clone(),
                        )),
                        transition: TeleportTransition {
                            portal_ticket,
                            ..TeleportTransition::absolute(dest_world.clone(), position, yaw, pitch)
                        },
                        revision: command_revision,
                        epoch: command_epoch,
                    },
                    Some(ticket.clone()),
                );
            } else if let TransferOrigin::Approved {
                teleport_revision,
                revision,
                epoch,
                role,
                ..
            } = origin
            {
                source_world.retry_portal_teleport(
                    self.entity_id,
                    teleport_revision,
                    cause,
                    crate::world::portal::PortalDestination::Retry {
                        stage: crate::world::portal::RetryStage::Cargo {
                            passengers: passenger_teleports.clone(),
                            role: role.clone(),
                        },
                        transition: TeleportTransition {
                            portal_ticket,
                            ..TeleportTransition::absolute(dest_world.clone(), position, yaw, pitch)
                        },
                        revision,
                        epoch,
                    },
                    ticket.cloned(),
                );
            }
            None
        };
        // A listener can redirect the carrier or an individual rider. Resume
        // the approved destination with its own region before claiming cargo.
        if !matches!(origin, TransferOrigin::Direct { .. })
            && !dest_world.permits_plugin_teleport(position)
        {
            return retry();
        }
        // The root holds both guards through all recursive passenger moves.
        // An unload can still fail, so only a closed world cancels the retry.
        let _admission = if matches!(origin, TransferOrigin::Passenger { .. }) {
            None
        } else {
            let (Ok(source), Ok(destination)) = (
                source_world.transfers_open.try_read(),
                dest_world.transfers_open.try_read(),
            ) else {
                return retry();
            };
            if !*source || !*destination {
                return None;
            }
            Some((source, destination))
        };
        let mount = chested_mount(old_arc.as_ref());
        if !matches!(origin, TransferOrigin::Passenger { .. }) {
            let revision = self.riding_revision();
            let epoch = self.portal_epoch.load(Ordering::Acquire);
            // A replaced seat and its entire subtree stay behind. Their UUIDs
            // and cargo must not block admission of the original request.
            let passengers: Vec<_> = self
                .passenger_branches(|rider| {
                    passenger_teleports.get(&rider.entity_id) == Some(&rider.passenger_revision())
                })
                .filter(|rider| rider.get_player().is_none())
                .collect();
            // A passenger cannot ask its carrier to retry after detachment.
            // Reserve ordinary riders too, before either world loses the tree.
            for node in std::iter::once(&old_arc).chain(&passengers) {
                if let Some(horse) = chested_mount(node.as_ref()) {
                    close_mount_menus(source_world, horse);
                }
            }
            if self.is_removed()
                || self.riding_revision() != revision
                || self.portal_epoch.load(Ordering::Acquire) != epoch
            {
                return None;
            }
            // Direct non-cargo moves historically transfer riders independently
            // when the destination already has the carrier. A temporary UUID
            // reservation must instead leave the source tree intact.
            let reserve_root = !matches!(origin, TransferOrigin::Direct { .. })
                || ((ticket.is_some()
                    || self.has_vehicle()
                    || self.is_boat_or_minecart()
                    || self.has_passengers())
                    && dest_world.get_entity_by_uuid(self.entity_uuid).is_none())
                || carries_transfer_cargo(old_arc.as_ref())
                || passengers
                    .iter()
                    .any(|rider| carries_transfer_cargo(rider.as_ref()));
            for node in reserve_root
                .then_some(&old_arc)
                .into_iter()
                .chain(&passengers)
            {
                let id = node.get_entity().entity_uuid;
                let Some(reserve) = dest_world.reserve_vehicle_transfer(id) else {
                    if dest_world.get_entity_by_uuid(id).is_some() {
                        return None;
                    }
                    return retry();
                };
                reservations.insert(id, reserve);
            }
            if passengers.iter().any(|rider| {
                carries_transfer_cargo(rider.as_ref()) && !passenger_cargo_ready(rider.as_ref())
            }) {
                return retry();
            }
            if matches!(origin, TransferOrigin::Direct { .. })
                && carries_transfer_cargo(old_arc.as_ref())
                && self.has_vehicle()
                && !passenger_cargo_ready(old_arc.as_ref())
            {
                return retry();
            }
        }

        // Dismount before claiming removal so dismount event handlers still see the entity in
        // `source_world`. If a plugin cancels the dismount, abort the cross-world transfer.
        if let TransferOrigin::Direct { request, .. } = origin
            && let Some(vehicle) = self.get_vehicle()
        {
            let busy = std::cell::Cell::new(false);
            vehicle.get_entity().remove_passenger_validated(
                self.entity_id,
                PassengerRemoval::Teleport,
                Some(command_revision),
                &|| {
                    if self.teleport_revision() != request
                        || !self.transfer_current(command_revision, command_epoch)
                    {
                        return false;
                    }
                    // Saving cargo reads the vehicle link. Check after both
                    // exit events, under the commit lock but before locking the link.
                    if carries_transfer_cargo(old_arc.as_ref())
                        && !passenger_cargo_ready(old_arc.as_ref())
                    {
                        busy.set(true);
                        return false;
                    }
                    true
                },
                || self.teleport_revision() == request,
            );
            if busy.get() {
                return retry();
            }
            if self.has_vehicle()
                || self.teleport_revision() != request
                || !self.command_transfer_current(command_revision, command_epoch)
            {
                return None;
            }
        }

        // Do not claim removal until the mount's cargo is complete and locked.
        // A busy chest must stay in the source dimension with its owner.
        let mut nbt = NbtCompound::new();
        let container = old_arc.has_container_inventory();
        let prepared = if let Some(reserve) = reservations.remove(&self.entity_uuid) {
            write_entity_data(old_arc.as_ref(), &mut nbt);
            nbt.child_tags.remove("leash");
            nbt.child_tags.remove("RaidId");
            let replacement =
                crate::entity::r#type::load_static_entity_from_nbt(&nbt, position, dest_world)?;
            if replacement.get_entity().entity_uuid != self.entity_uuid
                || replacement.get_entity().is_removed()
            {
                return None;
            }
            Some((replacement, reserve))
        } else {
            None
        };
        let commit = source_world
            .riding_link_commits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Use the disconnect handoff order. A shear or an open inventory can
        // invalidate the snapshot before the source is claimed.
        let inventory = if let Some(horse) = mount {
            let Some(equipment) = lock_saved_equipment(old_arc.as_ref(), &nbt, true) else {
                return retry();
            };
            if nbt.get_bool("ChestedHorse") != Some(horse.has_chest())
                || (horse.has_chest() && nbt.get_list("Items").is_none())
            {
                return retry();
            }
            let Some(inventory) = horse.horse_data().lock_saved_cargo(&nbt) else {
                return retry();
            };
            Some((equipment, inventory))
        } else {
            None
        };
        let cargo = if container {
            let Some(cargo) = vehicle_inventory(old_arc.as_ref())?.lock_matching_cargo(&nbt) else {
                return retry();
            };
            Some(cargo)
        } else {
            None
        };
        let current = match origin {
            TransferOrigin::Direct { request, .. } => {
                self.teleport_revision() == request
                    && self.command_transfer_current(command_revision, command_epoch)
            }
            TransferOrigin::Passenger {
                teleport_revision,
                revision,
                epoch,
                ..
            }
            | TransferOrigin::Approved {
                teleport_revision,
                revision,
                epoch,
                ..
            } => {
                self.teleport_revision() == teleport_revision
                    && self.transfer_current(revision, epoch)
            }
        };
        if !current || self.has_vehicle() || !source_world.claim_dimension_transfer(self) {
            return None;
        }
        self.removed.store(true, Ordering::Release);
        if let Some(cargo) = cargo {
            cargo.retire();
        }
        let riders = self.passengers_with_revisions();
        // Keep detached riders registered until their move completes or the
        // queue takes over the pin, including during sibling callbacks.
        let _pins: Vec<_> = riders
            .iter()
            .map(|(rider, _)| crate::world::TransferPin::new(rider))
            .collect();
        drop(commit);
        drop(inventory);

        // Vanilla `calculatePassengerTransition`: each passenger keeps its offset and
        // its rotation relative to the vehicle.
        let old_position = self.pos.load();
        let yaw_delta = yaw.map(|y| y - self.yaw.load());
        let pitch_delta = pitch.map(|p| p - self.pitch.load());

        let detached: Vec<_> = riders
            .into_iter()
            .filter_map(|(passenger, revision)| {
                // Release every current seat on the departing carrier, but
                // only transfer the attachment that preceded the callbacks.
                let teleport_revision = passenger_teleports
                    .get(&passenger.get_entity().entity_id)
                    .filter(|original| original.riding == revision)
                    .map(|original| original.teleport);
                let (revision, origin) = self.detach_passenger_if_current(
                    passenger.get_entity().entity_id,
                    None,
                    Some(revision),
                    &|| true,
                )?;
                Some((passenger, revision, origin, teleport_revision?))
            })
            .collect();

        // Passengers are transferred separately.
        if prepared.is_none() {
            old_arc.write_nbt(&mut nbt);
            nbt.child_tags.remove("Passengers");
        }
        nbt.child_tags.remove("leash");
        nbt.child_tags.remove("RaidId");

        // Release leashes in `source_world`, dropping the lead item when allowed.
        if !self.drop_leash() {
            self.remove_leash();
        }
        *self
            .delayed_leash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        for leashee in self.leashable_leashed_to() {
            let leashee_entity = leashee.get_entity();
            if leashee_entity
                .get_leash_holder()
                .is_some_and(|holder| holder.get_entity().entity_id == self.entity_id)
                && !leashee_entity.drop_leash()
            {
                leashee_entity.remove_leash();
            }
        }

        // Remove from `source_world` raid under `raids_tick_lock`.
        if let Some(mob) = old_arc.get_mob()
            && let Some(raider) = mob.as_raider()
            && let Some(raid_id) = raider.get_raider_data().raid_id.load()
        {
            let _tick_guard = source_world
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut raids = source_world
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(raid) = raids.get_mut(raid_id) {
                if raider.is_patrol_leader() {
                    raid.remove_leader(raider.get_wave());
                }
                raid.remove_from_raid(source_world, self.entity_uuid, raider, true);
            } else {
                raider.get_raider_data().raid_id.store(None);
            }
        }

        // Tear down `source_world` registration in the same order as `World::discard_entity`.
        source_world.unregister_entity(old_arc.as_ref());

        // Transfer non-player passengers recursively before spawning the new vehicle so they can
        // re-mount immediately. Defer player passengers until `new_entity` exists in `dest_world`
        // so they can re-mount once `Player::teleport_world` finishes.
        let order: Arc<[uuid::Uuid]> = detached
            .iter()
            .map(|(rider, ..)| rider.get_entity().entity_uuid)
            .collect();
        let mut new_passengers = Vec::with_capacity(detached.len());
        let mut player_passengers = Vec::new();
        let mut deferred = Vec::new();
        for (passenger, revision, origin, teleport_revision) in detached {
            if passenger.get_entity().teleport_revision() != teleport_revision
                || passenger.get_entity().riding_revision() != revision
            {
                continue;
            }
            let passenger_entity = passenger.get_entity();
            let passenger_position = position + (passenger_entity.pos.load() - old_position);
            let (yaw, pitch) = Self::teleport_look(passenger.as_ref());
            let passenger_yaw = yaw_delta.map(|delta| yaw + delta);
            let passenger_pitch = pitch_delta.map(|delta| pitch + delta);
            if passenger.get_player().is_some() {
                if let Some(origin) = origin {
                    let mut destination = TeleportTransition::absolute(
                        dest_world.clone(),
                        passenger_position,
                        passenger_yaw,
                        passenger_pitch,
                    );
                    destination.portal_ticket = portal_ticket;
                    if cause == TeleportCause::NetherPortal {
                        destination.relative_rotation = true;
                        destination.yaw = yaw_delta;
                        destination.pitch = pitch_delta;
                    }
                    player_passengers.push((passenger, destination, origin));
                }
            } else {
                let epoch = passenger_entity.portal_epoch.load(Ordering::Acquire);
                // A veto leaves the passenger in the source. A temporary edit
                // after this callback instead resumes the approved move.
                let Some(exit) = passenger_entity.fire_teleport_event(passenger_position) else {
                    continue;
                };
                if passenger_entity.teleport_revision() != teleport_revision {
                    continue;
                }
                let exit = passenger.teleport_position(exit);
                let retry = std::cell::Cell::new(false);
                if let Some(new_passenger) = passenger_entity.transfer_admitted(
                    source_world,
                    dest_world,
                    exit,
                    portal_ticket,
                    passenger_yaw,
                    passenger_pitch,
                    cause,
                    TransferOrigin::Passenger {
                        teleport_revision,
                        revision,
                        epoch,
                        retry: &retry,
                        ticket,
                    },
                    passenger_teleports,
                    reservations,
                ) {
                    new_passengers.push(new_passenger);
                } else if retry.get() {
                    let mut transition = TeleportTransition::absolute(
                        dest_world.clone(),
                        exit,
                        passenger_yaw,
                        passenger_pitch,
                    );
                    transition.portal_ticket = portal_ticket;
                    deferred.push((
                        passenger_entity.entity_id,
                        transition,
                        revision,
                        epoch,
                        teleport_revision,
                    ));
                }
            }
        }

        let (replacement, reservation) = if let Some((entity, reservation)) = prepared {
            (Some(entity), Some(reservation))
        } else {
            (
                crate::entity::r#type::load_static_entity_from_nbt(&nbt, position, dest_world),
                None,
            )
        };
        let transferred = replacement.and_then(|new_entity| {
            let new_base = new_entity.get_entity();
            if cause == TeleportCause::NetherPortal {
                new_base
                    .velocity
                    .store(self.nether_portal_velocity(old_arc.known_movement(), yaw));
            }
            new_base.apply_teleport_transform(position, yaw, pitch);
            new_base.last_pos.store(position);
            match new_entity.get_mob() {
                Some(mob) => mob.mob_init_data_tracker(),
                None => new_entity.init_data_tracker(),
            }
            for passenger in &new_passengers {
                new_base.restore_passenger_link(&new_entity, &passenger.entity, None, || {
                    passenger.current()
                });
            }
            let revision = new_base.passenger_revision();
            let epoch = new_base.portal_epoch.load(Ordering::Acquire);
            if reservation.map_or_else(
                || dest_world.add_entity_silent(new_entity.clone()),
                |reservation| reservation.publish(&new_entity),
            ) {
                return Some(TransferredEntity {
                    entity: new_entity,
                    revision,
                    epoch,
                });
            }
            // The passengers registered independently. Undo only links
            // still owned by this rejected carrier before its Arc drops.
            for passenger in new_passengers {
                let id = passenger.entity.get_entity().entity_id;
                if new_base.has_passenger(id) {
                    new_base.remove_passenger_sync(id);
                }
            }
            None
        });
        // Direct callers run the hook themselves. Recursive and resumed
        // passengers must finish it before their parent restores the seat:
        // merging with a nearby item can consume the replacement.
        if !matches!(origin, TransferOrigin::Direct { .. })
            && let Some(moved) = &transferred
        {
            old_arc.on_teleported(dest_world, Teleported::ToWorld(moved.entity.clone()));
        }
        // Even when recreation fails, the unmounted fallback must belong to
        // the detached session and must not supersede a newer teleport.
        // Use the state captured before publication, not the state after
        // callbacks or a delayed player arrival may have moved the carrier.
        let seat = transferred.as_ref().map(|vehicle| TransferredSeat {
            vehicle_id: vehicle.entity.get_entity().entity_id,
            teleport: vehicle.revision.teleport,
            epoch: vehicle.epoch,
            order,
        });
        for (passenger, transition, revision, epoch, teleport_revision) in deferred {
            source_world.retry_portal_teleport(
                passenger,
                teleport_revision,
                cause,
                crate::world::portal::PortalDestination::Retry {
                    stage: crate::world::portal::RetryStage::Cargo {
                        passengers: passenger_teleports.clone(),
                        role: TransferRole::Passenger(seat.clone()),
                    },
                    transition,
                    revision,
                    epoch,
                },
                ticket.cloned(),
            );
        }
        for (passenger, destination, origin) in player_passengers {
            if let Some(player) = passenger.get_player()
                && let Some(transfer) =
                    player.transfer_with_vehicle(destination, cause, seat.clone(), origin)
            {
                player.spawn_task(transfer);
            }
        }
        transferred
    }

    pub fn get_eye_pos(&self) -> Vector3<f64> {
        let pos = self.pos.load();
        Vector3::new(pos.x, pos.y + self.get_eye_height(), pos.z)
    }

    /// No colliding block between the two eye positions (vanilla's default sight check).
    #[must_use]
    pub fn has_line_of_sight(&self, other: &Self) -> bool {
        let world = self.world.load();
        if !Arc::ptr_eq(&world, &other.world.load()) {
            return false;
        }
        let from = self.get_eye_pos();
        let to = other.get_eye_pos();
        let distance_sq = from.squared_distance_to_vec(&to);
        if distance_sq.is_nan() || distance_sq > 128.0 * 128.0 {
            return false;
        }
        world
            .clip(&pumpkin_world::clip::ClipContext::new(
                from,
                to,
                pumpkin_world::clip::ClipBlock::Collider,
                pumpkin_world::clip::ClipFluid::None,
            ))
            .is_miss
    }

    pub fn get_eye_y(&self) -> f64 {
        self.pos.load().y + f64::from(self.entity_dimension.load().eye_height)
    }

    pub fn is_removed(&self) -> bool {
        self.removal_reason.load().is_some()
    }

    pub fn is_alive(&self) -> bool {
        !self.is_removed()
    }

    #[must_use]
    pub fn is_affected_by_blocks(&self) -> bool {
        !self.is_removed()
            && (!self.no_physics.load(Ordering::Relaxed)
                || self
                    .behavior
                    .as_ref()
                    .is_some_and(|behavior| behavior.affected_by_blocks_without_physics()))
    }

    #[must_use]
    pub fn is_in_wall(&self) -> bool {
        if self.no_physics.load(Ordering::Relaxed) {
            return false;
        }

        let eye_pos = self.get_eye_pos();
        let half_width = (f64::from(self.entity_dimension.load().width) * 0.8) / 2.0;
        let eye_bb = BoundingBox::new(
            Vector3::new(eye_pos.x - half_width, eye_pos.y, eye_pos.z - half_width),
            Vector3::new(
                eye_pos.x + half_width,
                eye_pos.y + 1.0e-6,
                eye_pos.z + half_width,
            ),
        );
        let min = eye_bb.min_block_pos();
        let max = eye_bb.max_block_pos();
        let world = self.world.load();

        for pos in BlockPos::iterate(min, max) {
            let (block, state) = world.get_block_and_state(&pos);
            if state.is_air() {
                continue;
            }

            if blocks_movement(state, block.id) && state.is_full_cube() {
                return true;
            }
        }

        false
    }

    pub const LEASH_SNAP_DISTANCE: f64 = 12.0;
    pub const LEASH_ELASTIC_DISTANCE: f64 = 6.0;

    #[expect(
        clippy::needless_pass_by_value,
        reason = "callers pass owned or cast Arc<dyn EntityBase>"
    )]
    /// Returns false if a plugin cancelled the leash event.
    pub fn leash_to(&self, holder: Arc<dyn EntityBase>) -> bool {
        self.fire_leash_event(&holder) && self.attach_leash(&holder)
    }

    /// Moves the leash to `holder` only while `expected_holder_id` still holds it. The check and
    /// the swap happen under one lock, so concurrent transfers (players' packets are handled in
    /// parallel) cannot both win. Returns whether the leash moved.
    pub fn leash_to_if_held_by(
        &self,
        expected_holder_id: i32,
        holder: &Arc<dyn EntityBase>,
    ) -> bool {
        let held_by = |leashed_to: &Option<Weak<dyn EntityBase>>| {
            leashed_to
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|current| current.get_entity().entity_id == expected_holder_id)
        };
        // Cheap check first so the plugin event only fires for entities that will move. Each lock
        // is released before the next call: the event and `attach_leash` may lock it again.
        let held = held_by(
            &self
                .leashed_to
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if !held || !self.fire_leash_event(holder) || !self.leave_vehicle_for_leash() {
            return false;
        }
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.has_vehicle() || !held_by(&leashed_to) {
            return false;
        }
        let old_holder = self.replace_leash_holder(&mut leashed_to, Some(holder));
        drop(leashed_to);
        self.send_leash_attached(holder);
        if let Some(old_holder) = old_holder.as_ref().and_then(Weak::upgrade) {
            old_holder.notify_leashee_removed();
        }
        true
    }

    pub(crate) fn attach_leash_if_free(&self, holder: &Arc<dyn EntityBase>) -> bool {
        if !self.leave_vehicle_for_leash() {
            return false;
        }
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.has_vehicle() || leashed_to.is_some() {
            return false;
        }
        self.replace_leash_holder(&mut leashed_to, Some(holder));
        drop(leashed_to);
        self.send_leash_attached(holder);
        true
    }

    /// Fires `PlayerLeashEntityEvent` when a player becomes the holder. Returns false if a plugin
    /// cancelled it.
    pub(crate) fn fire_leash_event(&self, holder: &Arc<dyn EntityBase>) -> bool {
        let world = self.world.load();
        if let Some(server) = world.server.upgrade()
            && let Some(player) = holder.get_player()
            && let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id)
        {
            let mut event =
                crate::plugin::api::events::player::player_leash_entity::PlayerLeashEntityEvent {
                    player: player_arc,
                    entity_id: self.entity_id,
                    holder_id: holder.get_entity().entity_id,
                    cancelled: false,
                };
            event = server.plugin_manager.fire_blocking(&server, event);
            return !event.cancelled;
        }
        true
    }

    pub fn attach_leash(&self, holder: &Arc<dyn EntityBase>) -> bool {
        if !self.leave_vehicle_for_leash() {
            return false;
        }
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.has_vehicle() {
            return false;
        }
        let old_holder = self.replace_leash_holder(&mut leashed_to, Some(holder));
        drop(leashed_to);
        self.send_leash_attached(holder);
        if let Some(old_holder) = old_holder.as_ref().and_then(Weak::upgrade)
            && old_holder.get_entity().entity_id != holder.get_entity().entity_id
        {
            old_holder.notify_leashee_removed();
        }
        true
    }

    fn replace_leash_holder(
        &self,
        leashed_to: &mut std::sync::MutexGuard<'_, Option<Weak<dyn EntityBase>>>,
        holder: Option<&Arc<dyn EntityBase>>,
    ) -> Option<Weak<dyn EntityBase>> {
        // The holder and its metadata change together. A delayed notification must
        // never reapply the previous holder's flags after boarding.
        self.leash_release_cancelled.store(false, Ordering::Relaxed);
        if holder.is_some() {
            self.init_bedrock_flags();
            self.bedrock_flags
                .fetch_or(1i64 << entity_data_flag::LEASHED, Ordering::Relaxed);
            self.reset_angular_leash_momentum();
            *self
                .delayed_leash
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        } else {
            self.bedrock_flags
                .fetch_and(!(1i64 << entity_data_flag::LEASHED), Ordering::Relaxed);
        }
        let saved_holder = holder.and_then(|holder| {
            let entity = holder.get_entity();
            // A knot's save key is its current position, which can move after attachment.
            (entity.entity_type != &EntityType::LEASH_KNOT).then(|| {
                Box::new(SavedLeashHolder {
                    holder: Arc::downgrade(holder),
                    uuid: entity.entity_uuid,
                })
            })
        });
        *self
            .saved_leash_holder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = saved_holder;
        std::mem::replace(&mut **leashed_to, holder.map(Arc::downgrade))
    }

    fn leave_vehicle_for_leash(&self) -> bool {
        if let Some(vehicle) = self.get_vehicle() {
            vehicle.get_entity().remove_passenger(self.entity_id);
        }
        self.get_vehicle().is_none()
    }

    /// Vanilla `Entity.resetAngularLeashMomentum`.
    pub(crate) fn reset_angular_leash_momentum(&self) {
        self.leash_angular_momentum.store(0.0);
    }

    /// Tell clients about the new holder. Call it without holding
    /// `leashed_to`: sending the packet runs plugin handlers that may lock it again.
    fn send_leash_attached(&self, holder: &Arc<dyn EntityBase>) {
        self.publish_leash(holder.get_entity().entity_id);
    }

    fn publish_leash(&self, holder_entity_id: i32) {
        self.publish_leash_with(holder_entity_id, |holder_entity_id, flags| {
            let je_packet = pumpkin_protocol::java::client::play::CSetEntityLink::new(
                self.entity_id,
                holder_entity_id,
                true,
            );
            let mut bedrock_meta = SyncedActorDataList::new();
            bedrock_meta.set(
                entity_data_key::LEASH_HOLDER,
                MetadataValue::Int64(i64::from(holder_entity_id)),
            );
            bedrock_meta.set(
                entity_data_key::FLAGS,
                MetadataValue::Int64(self.with_derived_flags(flags)),
            );
            let be_packet = CSetActorData {
                target_runtime_id: VarULong(self.entity_id as u64),
                actor_data: bedrock_meta,
                synced_properties: PropertySyncData::default(),
                tick: VarULong(0),
            };

            self.world.load().broadcast_to_chunk_editioned(
                self.chunk_pos.load(),
                &je_packet,
                &be_packet,
            );
        });
        // A leash update replaces the whole primary word, including mob flags.
        if !self.is_removed() {
            self.bedrock_flags_dirty.store(true, Ordering::Release);
        }
    }

    fn publish_leash_with(&self, mut holder_entity_id: i32, mut send: impl FnMut(i32, i64)) {
        let current = || {
            self.get_leash_holder()
                .map_or(-1, |h| h.get_entity().entity_id)
        };
        if current() != holder_entity_id {
            return;
        }
        // Packet listeners can change the holder or flags on every send.
        if self.publishing_leash.swap(true, Ordering::AcqRel) {
            self.leash_dirty.store(true, Ordering::Release);
            return;
        }
        for _ in 0..2 {
            if self.is_removed() {
                break;
            }
            self.leash_dirty.store(false, Ordering::Release);
            holder_entity_id = current();
            let flags = self.bedrock_flags.load(Ordering::Acquire);
            send(holder_entity_id, flags);
            if current() == holder_entity_id && flags == self.bedrock_flags.load(Ordering::Acquire)
            {
                break;
            }
            self.leash_dirty.store(true, Ordering::Release);
        }
        self.publishing_leash.store(false, Ordering::Release);
    }

    /// Removes the leash unless plugins cancel, returning whether this call removed it.
    pub fn unleash(&self) -> bool {
        self.unleash_held_by(None)
    }

    fn unleash_held_by(&self, held_by: Option<i32>) -> bool {
        let Some(holder) = self.get_leash_holder() else {
            return false;
        };
        let holder_id = holder.get_entity().entity_id;
        if held_by.is_some_and(|expected| expected != holder_id) {
            return false;
        }
        self.fire_unleash_events(Some(&holder)) && self.take_leash(Some(holder_id))
    }

    fn fire_unleash_events(&self, holder: Option<&Arc<dyn EntityBase>>) -> bool {
        let world = self.world.load();
        let Some(server) = world.server.upgrade() else {
            return true;
        };
        let mut event = crate::plugin::api::events::entity::entity_unleash::EntityUnleashEvent::new(
            self.entity_id,
            "unleashed".to_string(),
        );
        event = server.plugin_manager.fire_blocking(&server, event);
        if event.cancelled {
            return false;
        }
        if let Some(player) = holder.and_then(|holder| holder.get_player())
            && let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id)
        {
            let event = crate::plugin::api::events::player::player_unleash_entity::PlayerUnleashEntityEvent {
                player: player_arc,
                entity_id: self.entity_id,
                cancelled: false,
            };
            let event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
        }
        true
    }

    fn release_leash_on_tick(&self, holder: Option<&Arc<dyn EntityBase>>, drop_lead: bool) {
        if self.leash_release_cancelled.load(Ordering::Relaxed) {
            return;
        }
        if !self.fire_unleash_events(holder) {
            self.leash_release_cancelled.store(true, Ordering::Relaxed);
            return;
        }
        let released = holder.map_or_else(
            || self.take_expired_leash(),
            |holder| self.take_leash(Some(holder.get_entity().entity_id)),
        );
        if released && drop_lead {
            self.spawn_at_location(ItemStack::new(1, &pumpkin_data::item::Item::LEAD));
        }
    }

    /// Cuts leash connections, returning `None` when there are none to cut.
    /// `Some(false)` means no cut succeeded; callers must not fall through to shearing.
    pub fn shear_off_all_leash_connections(
        &self,
        caller: &(impl EntityBase + ?Sized),
        player: Option<&Arc<Player>>,
    ) -> Option<bool> {
        let world = self.world.load();
        let area = BoundingBox::of_size(self.bounding_box.load().get_center(), 32.0, 32.0, 32.0);
        let connections = world
            .get_entities_at_box(&area)
            .into_iter()
            .filter(|entity| {
                entity
                    .get_entity()
                    .get_leash_holder()
                    .is_some_and(|holder| holder.get_entity().entity_id == self.entity_id)
            })
            .collect::<Vec<_>>();
        if self.get_leash_holder().is_none() && connections.is_empty() {
            return None;
        }
        let mut dropped = self.drop_leash_from_shearing(player, None);
        for entity in connections {
            dropped |= entity
                .get_entity()
                .drop_leash_from_shearing(player, Some(self.entity_id));
        }
        if dropped {
            world.emit_game_event_with_context(
                GameEvent::Shear.name(),
                self.pos.load(),
                &crate::world::game_event::GameEventContext::new(
                    player.map(|player| player.as_ref() as &dyn EntityBase),
                    None,
                ),
            );
            world.play_sound(
                Sound::ItemShearsSnip,
                player.map_or_else(|| caller.sound_source(), |player| player.sound_source()),
                &self.block_pos.load().to_centered_f64(),
            );
        }
        Some(dropped)
    }

    fn drop_leash_from_shearing(&self, player: Option<&Arc<Player>>, held_by: Option<i32>) -> bool {
        let Some(holder) = self.get_leash_holder() else {
            return false;
        };
        if held_by.is_some_and(|holder_id| holder.get_entity().entity_id != holder_id) {
            return false;
        }
        if let Some(server) = self.world.load().server.upgrade() {
            let event = crate::plugin::api::events::entity::entity_unleash::EntityUnleashEvent::new(
                self.entity_id,
                "unleashed".to_string(),
            );
            let event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
            if let Some(player) = player {
                let event = crate::plugin::api::events::player::player_unleash_entity::PlayerUnleashEntityEvent {
                    player: player.clone(),
                    entity_id: self.entity_id,
                    cancelled: false,
                };
                let event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return false;
                }
            }
        }
        if !self.take_leash(held_by) {
            return false;
        }
        self.spawn_at_location(ItemStack::new(1, &pumpkin_data::item::Item::LEAD));
        true
    }

    /// Removes the leash, returning whether this call took the connection.
    pub fn remove_leash(&self) -> bool {
        self.take_leash(None)
    }

    fn take_leash(&self, held_by: Option<i32>) -> bool {
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holder_id) = held_by
            && leashed_to
                .as_ref()
                .and_then(Weak::upgrade)
                .is_none_or(|holder| holder.get_entity().entity_id != holder_id)
        {
            return false;
        }
        let old_holder = self.replace_leash_holder(&mut leashed_to, None);
        drop(leashed_to);
        if let Some(old_holder) = &old_holder {
            self.finish_leash_removal(old_holder);
        }
        old_holder.is_some()
    }

    fn finish_leash_removal(&self, old_holder: &Weak<dyn EntityBase>) {
        self.send_leash_removed();
        if let Some(holder) = old_holder.upgrade() {
            holder.notify_leashee_removed();
        }
    }

    pub fn drop_leash(&self) -> bool {
        if !self.has_leash_data() {
            return false;
        }
        let removed = if self.is_leashed() {
            self.unleash()
        } else {
            self.fire_unleash_events(None) && self.take_expired_leash()
        };
        if !removed {
            return false;
        }
        self.spawn_at_location(ItemStack::new(1, &pumpkin_data::item::Item::LEAD));
        true
    }

    fn take_expired_leash(&self) -> bool {
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if leashed_to
            .as_ref()
            .is_none_or(|holder| holder.strong_count() > 0)
        {
            return false;
        }
        self.replace_leash_holder(&mut leashed_to, None);
        drop(leashed_to);
        self.send_leash_removed();
        true
    }

    fn has_leash_holder_link(&self) -> bool {
        self.leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    pub fn has_leash_data(&self) -> bool {
        self.has_leash_holder_link()
            || self
                .delayed_leash
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
    }

    /// Vanilla `Leashable.leashableLeashedTo`: entities in the 32 block box around this one
    /// that are leashed to it.
    pub fn leashable_leashed_to(&self) -> Vec<Arc<dyn EntityBase>> {
        leashable_in_area(
            &self.world.load(),
            self.bounding_box.load().get_center(),
            self.entity_id,
        )
    }

    pub fn drop_all_leash_connections(&self) -> bool {
        let world = self.world.load();
        let mut dropped = self.drop_leash();
        for other in self.leashable_leashed_to() {
            let other = other.get_entity();
            // Another player may have moved this leash since the scan.
            let still_held = other
                .get_leash_holder()
                .is_some_and(|holder| holder.get_entity().entity_id == self.entity_id);
            if still_held && other.drop_leash() {
                dropped = true;
            }
        }

        if dropped {
            if self.entity_type == &EntityType::LEASH_KNOT {
                self.remove();
            }
            world.emit_game_event(
                pumpkin_data::game_event::GameEvent::Shear.name(),
                self.pos.load(),
            );
        }
        dropped
    }

    fn send_leash_removed(&self) {
        self.publish_leash(-1);
    }

    pub fn write_leash_data(&self, nbt: &mut NbtCompound) {
        let attachment = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|weak| {
                if let Some(holder) = weak.upgrade() {
                    let entity = holder.get_entity();
                    return Some(if entity.entity_type == &EntityType::LEASH_KNOT {
                        DelayedLeash::Knot(entity.block_pos.load())
                    } else {
                        DelayedLeash::Entity(entity.entity_uuid)
                    });
                }
                self.saved_leash_holder
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .filter(|saved| Weak::ptr_eq(&saved.holder, weak))
                    .map(|saved| DelayedLeash::Entity(saved.uuid))
            });
        let leash = attachment.or_else(|| {
            *self
                .delayed_leash
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        match leash {
            Some(DelayedLeash::Entity(uuid)) => {
                let mut tag = NbtCompound::new();
                tag.put_uuid("UUID", uuid);
                nbt.put_compound("leash", tag);
            }
            Some(DelayedLeash::Knot(pos)) => nbt.put("leash", block_pos_to_tag(pos)),
            None => {}
        }
    }

    pub fn read_leash_data(&self, nbt: &NbtCompound) {
        let leash = match nbt.get("leash") {
            Some(NbtTag::Compound(tag)) => tag.get_uuid("UUID").map(DelayedLeash::Entity),
            Some(pos @ NbtTag::IntArray(_)) => block_pos_from_tag(pos).map(DelayedLeash::Knot),
            _ => None,
        };
        if leash.is_none() {
            self.remove_leash();
        }
        let mut leashed_to = self
            .leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.replace_leash_holder(&mut leashed_to, None);
        drop(leashed_to);
        *self
            .delayed_leash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = leash;
    }

    fn restore_leash_from_save(&self, delayed: DelayedLeash) {
        let world = self.world.load();
        let holder = match delayed {
            DelayedLeash::Entity(uuid) => world.get_entity_by_uuid(uuid).or_else(|| {
                world
                    .get_player_by_uuid(uuid)
                    .map(|p| p as Arc<dyn EntityBase>)
            }),
            DelayedLeash::Knot(pos) => Some(LeashKnotEntity::get_or_create(&world, pos)),
        };
        if let Some(holder) = holder {
            self.attach_leash(&holder);
        } else if self.tick_count.load(Relaxed) > LEASH_RESTORE_TIMEOUT {
            self.spawn_at_location(ItemStack::new(1, &pumpkin_data::item::Item::LEAD));
            *self
                .delayed_leash
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    /// Applies leash snapping and the elastic pull. Mobs handle the other outcomes.
    pub fn tick_leash(&self, caller: &dyn EntityBase) -> LeashTick {
        let delayed = *self
            .delayed_leash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(delayed) = delayed {
            self.restore_leash_from_save(delayed);
        }

        let holder = {
            let Ok(guard) = self.leashed_to.try_lock() else {
                return LeashTick::NotLeashed;
            };
            let Some(holder) = guard.as_ref() else {
                return LeashTick::NotLeashed;
            };
            holder.upgrade()
        };

        let world = self.world.load();
        let stale_holder = holder.clone();
        let Some(holder) = holder
            .filter(|holder| caller.can_interact_with_level() && holder.can_interact_with_level())
        else {
            self.release_leash_on_tick(
                stale_holder.as_ref(),
                world.level_info.load().game_rules.entity_drops,
            );
            return LeashTick::NotLeashed;
        };
        let holder_entity = holder.get_entity();
        if !Arc::ptr_eq(&holder_entity.world.load(), &world) {
            return LeashTick::NotLeashed;
        }

        let distance = self.leash_distance_to(holder_entity);
        holder.notify_leash_holder(caller);
        if distance > caller.leash_snap_distance() {
            let holder_pos = holder_entity.pos.load();
            self.world
                .load()
                .play_sound(Sound::ItemLeadBreak, SoundCategory::Neutral, &holder_pos);
            // Vanilla `leashTooFarBehaviour`
            self.drop_leash();
            return LeashTick::Snapped;
        }
        let elastic_threshold = caller.leash_elastic_distance()
            - f64::from(holder_entity.width())
            - f64::from(self.width());
        let result = if distance > elastic_threshold
            && self.check_elastic_interactions(caller, holder.as_ref())
        {
            LeashTick::Elastic(holder)
        } else {
            LeashTick::CloseRange(holder)
        };

        let momentum = self.leash_angular_momentum.load();
        self.yaw.store(self.yaw.load() - momentum as f32);
        self.leash_angular_momentum
            .store(momentum * f64::from(self.leash_angular_friction()));
        result
    }

    /// Pulls the entity back with a damped spring on each attachment point beyond the slack.
    fn check_elastic_interactions(&self, caller: &dyn EntityBase, holder: &dyn EntityBase) -> bool {
        let quad_connection = holder.support_quad_leash_as_holder() && caller.support_quad_leash();
        let slack_distance = caller.leash_elastic_distance();
        let (entity_points, holder_points): (&[Vector3<f64>], &[Vector3<f64>]) = if quad_connection
        {
            (
                &SHARED_QUAD_ATTACHMENT_POINTS,
                &SHARED_QUAD_ATTACHMENT_POINTS,
            )
        } else {
            (&[ENTITY_ATTACHMENT_POINT], &[LEASHER_ATTACHMENT_POINT])
        };

        let holder_entity = holder.get_entity();
        let entity_movement = holder_movement(caller);
        let entity_dimensions = Vector3::new(
            f64::from(self.width()),
            f64::from(self.height()),
            f64::from(self.width()),
        );
        let holder_dimensions = Vector3::new(
            f64::from(holder_entity.width()),
            f64::from(holder_entity.height()),
            f64::from(holder_entity.width()),
        );
        let entity_yaw = self.yaw.load().to_radians();
        let holder_yaw = holder_entity.yaw.load().to_radians();
        let entity_pos = self.pos.load();
        let holder_pos = holder_entity.pos.load();

        let mut force = Vector3::new(0.0, 0.0, 0.0);
        let mut torque = 0.0;
        let mut pulled = false;
        for (entity_point, holder_point) in entity_points.iter().zip(holder_points) {
            let lever_arm = y_rot(
                entity_point.multiply(
                    entity_dimensions.x,
                    entity_dimensions.y,
                    entity_dimensions.z,
                ),
                -entity_yaw,
            );
            let entity_attach = entity_pos + lever_arm;
            let holder_attach = holder_pos
                + y_rot(
                    holder_point.multiply(
                        holder_dimensions.x,
                        holder_dimensions.y,
                        holder_dimensions.z,
                    ),
                    -holder_yaw,
                );
            let attach_distance = (holder_attach - entity_attach).length();
            if attach_distance < slack_distance {
                continue;
            }
            let mut displacement =
                (holder_attach - entity_attach).normalize() * (attach_distance - slack_distance);
            torque += lever_arm.z * displacement.x - lever_arm.x * displacement.z;
            if entity_movement.dot(&displacement) >= 0.0 {
                displacement = displacement * f64::from(0.3f32);
            }
            force += displacement;
            pulled = true;
        }
        if !pulled {
            return false;
        }

        let scale = if quad_connection { 0.25 } else { 1.0 };
        self.leash_angular_momentum.store(
            self.leash_angular_momentum.load() + LEASH_TORSIONAL_ELASTICITY * torque * scale,
        );
        let relative_velocity = holder_movement(holder) - caller.known_movement();
        let pull = (force * scale).multiply(
            LEASH_AXIS_ELASTICITY.x,
            LEASH_AXIS_ELASTICITY.y,
            LEASH_AXIS_ELASTICITY.z,
        ) + relative_velocity * LEASH_STIFFNESS;
        self.velocity.store(self.velocity.load() + pull);
        self.velocity_dirty.store(true, Relaxed);
        true
    }

    fn leash_angular_friction(&self) -> f32 {
        if self.on_ground.load(Ordering::Relaxed) {
            let below = self.get_block_pos_below_that_affects_my_movement();
            self.world.load().get_block(&below).slipperiness * 0.91
        } else if self.touching_water.load(Ordering::Relaxed)
            || self.touching_lava.load(Ordering::Relaxed)
        {
            0.8
        } else {
            0.91
        }
    }

    /// Vanilla `Entity.checkFallDamage`.
    pub fn check_fall_damage(&self, caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        if !self.is_in_water() && y_motion < 0.0 {
            self.fall_distance
                .store(self.fall_distance.load() - f64::from(y_motion as f32));
        }
        if !on_ground {
            return;
        }
        let fall_distance = self.fall_distance.swap(0.0);
        if fall_distance > 0.0 {
            self.land_on_block(caller, fall_distance);
        }
    }

    fn land_on_block(&self, caller: &dyn EntityBase, fall_distance: f64) {
        let world = self.world.load_full();
        let (block, state) = world.get_block_and_state(&self.get_on_pos_legacy());
        world
            .block_registry
            .on_landed_upon(block, &world, fall_distance, caller);
        self.emit_hit_ground(caller, &world, state);
    }

    fn emit_hit_ground(&self, caller: &dyn EntityBase, world: &World, state: &BlockState) {
        let support = self
            .supporting_block_pos
            .load()
            .map_or(state, |pos| world.get_block_state(&pos));
        world.emit_game_event_with_context(
            GameEvent::HitGround.name(),
            self.pos.load(),
            &crate::world::game_event::GameEventContext::new(Some(caller), Some(support)),
        );
    }

    /// Vanilla `Entity.causeFallDamage`: no damage, only the passengers take the fall.
    pub fn cause_fall_damage(
        &self,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        if !self
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_FALL_DAMAGE_IMMUNE)
        {
            self.propagate_fall_to_passengers(fall_distance, damage_modifier, damage_type);
        }
        false
    }

    /// Vanilla `propagateFallToPassengers`.
    pub fn propagate_fall_to_passengers(
        &self,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) {
        let passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            passenger.cause_fall_damage_from(
                passenger.as_ref(),
                fall_distance,
                damage_modifier,
                damage_type,
            );
        }
    }

    /// Caps a fall a taut leash has caught.
    pub fn check_fall_distance_accumulation(&self) {
        if self.velocity.load().y > -0.5 && self.fall_distance.load() > 1.0 {
            self.fall_distance.store(1.0);
        }
    }

    fn leash_distance_to(&self, other: &Self) -> f64 {
        let center = |entity: &Self| {
            let bounding_box = entity.bounding_box.load();
            (bounding_box.min + bounding_box.max) * 0.5
        };
        (center(other) - center(self)).length()
    }

    pub fn spawn_at_location(&self, stack: ItemStack) {
        self.try_spawn_at_location(stack);
    }

    pub(crate) fn try_spawn_at_location(&self, stack: ItemStack) -> bool {
        self.spawn_at_location_with_lifetime(stack, Vector3::default(), false)
    }

    pub fn spawn_at_location_with_offset(&self, stack: ItemStack, offset: Vector3<f64>) {
        self.spawn_at_location_with_lifetime(stack, offset, false);
    }

    fn spawn_at_location_with_lifetime(
        &self,
        stack: ItemStack,
        offset: Vector3<f64>,
        extended: bool,
    ) -> bool {
        if stack.is_empty() || stack.is_broken() {
            return false;
        }
        let world = self.world.load();
        let pos = self.pos.load() + offset;
        let entity = Self::new(world.clone(), pos, &EntityType::ITEM);
        if !world.fire_item_spawn_event(&entity, &stack) {
            return false;
        }
        let item_entity = ItemEntity::new(entity, stack);
        if extended {
            item_entity.set_extended_lifetime();
        }
        world.spawn_entity(Arc::new(item_entity))
    }

    fn passengers_with_revisions(&self) -> Vec<(Arc<dyn EntityBase>, u64)> {
        self.passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|rider| (rider.clone(), rider.get_entity().riding_revision()))
            .collect()
    }

    fn passenger_snapshot(&self) -> Vec<Arc<dyn EntityBase>> {
        self.passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn get_first_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .first()
            .cloned()
    }

    /// Depth-first seat order, excluding the carrier. Release each list before
    /// visiting its children, which can belong to a different tick island.
    pub fn get_indirect_passengers(&self) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        self.passenger_branches(|_| true)
    }

    fn passenger_branches<F: Fn(&Entity) -> bool>(
        &self,
        include: F,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<F> {
        let mut pending = self.passenger_snapshot();
        pending.reverse();
        std::iter::from_fn(move || {
            let rider = loop {
                let next = pending.pop()?;
                if include(next.get_entity()) {
                    break next;
                }
            };
            pending.extend(
                rider
                    .get_entity()
                    .passengers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .rev()
                    .cloned(),
            );
            Some(rider)
        })
    }

    pub fn has_passengers(&self) -> bool {
        !self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    pub fn has_passenger(&self, id: i32) -> bool {
        self.passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|passenger| passenger.get_entity().entity_id == id)
    }

    /// Replaces the vehicle and returns the previous one.
    #[cfg(test)]
    pub(crate) fn set_vehicle(
        &self,
        vehicle: Option<Weak<dyn EntityBase>>,
    ) -> Option<Weak<dyn EntityBase>> {
        let mut current = self
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.riding.store(vehicle.is_some(), Ordering::Release);
        std::mem::replace(&mut *current, vehicle)
    }

    pub fn has_vehicle(&self) -> bool {
        self.riding.load(Ordering::Acquire)
            && self
                .vehicle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|v| v.strong_count() > 0)
    }

    pub fn get_vehicle(&self) -> Option<Arc<dyn EntityBase>> {
        if !self.riding.load(Ordering::Acquire) {
            return None;
        }
        self.vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
    }

    /// Dismounts from the current vehicle if riding one, matching vanilla `Entity.stopRiding`.
    /// Returns `true` when no vehicle remains mounted (`false` if cancelled by a plugin).
    pub fn stop_riding(&self) -> bool {
        if let Some(vehicle) = self.get_vehicle() {
            let _ = vehicle.get_entity().remove_passenger(self.entity_id);
        }
        !self.has_vehicle()
    }

    pub(crate) fn passenger_revision(&self) -> PassengerRevision {
        PassengerRevision {
            riding: self.riding_revision(),
            teleport: self.teleport_revision(),
        }
    }

    pub(crate) fn riding_revision(&self) -> u64 {
        self.riding_revision.load(Ordering::Acquire)
    }

    fn vehicle_chain(&self) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        std::iter::successors(self.get_vehicle(), |vehicle| {
            vehicle.get_entity().get_vehicle()
        })
    }

    /// Whether the entity `entity_id` is this entity's vehicle or one of its ancestors.
    #[must_use]
    pub fn rides_through(&self, entity_id: i32) -> bool {
        self.vehicle_chain()
            .any(|vehicle| vehicle.get_entity().entity_id == entity_id)
    }

    #[must_use]
    pub fn has_indirect_passenger(&self, passenger: &Self) -> bool {
        passenger
            .vehicle_chain()
            .any(|vehicle| std::ptr::eq(vehicle.get_entity(), self))
    }

    /// Vanilla `getRootVehicle`, with None representing the entity itself.
    pub fn get_root_vehicle(&self) -> Option<Arc<dyn EntityBase>> {
        self.vehicle_chain().last()
    }

    /// Only the direct mount whose controls belong to this rider.
    pub fn get_controlled_vehicle(&self) -> Option<Arc<dyn EntityBase>> {
        let vehicle = self.get_vehicle()?;
        std::ptr::eq(vehicle.get_controlling_passenger()?.get_entity(), self).then_some(vehicle)
    }

    /// Vanilla `isPassengerOfSameVehicle`: same root vehicle, or the same entity.
    #[must_use]
    pub fn is_passenger_of_same_vehicle(&self, other: &Self) -> bool {
        self.root_vehicle_id() == other.root_vehicle_id()
    }

    pub fn is_leashed(&self) -> bool {
        self.leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|h| h.strong_count() > 0)
    }

    pub fn get_leash_holder(&self) -> Option<Arc<dyn EntityBase>> {
        self.leashed_to
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(Weak::upgrade)
    }

    fn has_open_seat(&self, passenger: &dyn EntityBase, capacity: usize) -> bool {
        let passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        passengers.len() < capacity
            && !passengers
                .iter()
                .any(|p| p.get_entity().entity_id == passenger.get_entity().entity_id)
    }

    /// Vanilla checks serializability and couldAcceptPassenger even for forced rides.
    fn could_accept_passenger(&self) -> bool {
        self.entity_type.saveable
            && self.entity_type != &EntityType::MARKER
            && self.entity_type != &EntityType::OMINOUS_ITEM_SPAWNER
    }

    pub fn try_add_passenger(&self, vehicle: Arc<dyn EntityBase>, passenger: Arc<dyn EntityBase>) {
        let _ = self.add_passenger(vehicle, passenger);
    }

    pub fn add_passenger(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
    ) -> bool {
        self.add_passenger_with_force(vehicle, passenger, false)
    }

    pub fn add_passenger_forced(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
    ) -> bool {
        self.add_passenger_with_force(vehicle, passenger, true)
    }

    pub fn add_passenger_with_force(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
        force: bool,
    ) -> bool {
        Self::start_riding(passenger, vehicle, force)
    }

    /// Returns true only if this attachment survives the synchronous callbacks.
    /// A callback may eject a committed rider. Its exit and leash effects still apply.
    /// Rider-first admission shared by ordinary and forced rides. A mob can
    /// redirect the requested target before the vehicle commits either link.
    pub fn start_riding(
        passenger: Arc<dyn EntityBase>,
        vehicle: Arc<dyn EntityBase>,
        force: bool,
    ) -> bool {
        // Shulker.startRiding resets its face before base admission, even on failure.
        passenger.on_started_riding();
        let vehicle = match passenger.get_mob() {
            Some(mob) => mob.resolve_ride_target(vehicle),
            None => vehicle,
        };
        let vehicle_entity = vehicle.get_entity();
        let rider = passenger.get_entity();
        if std::ptr::eq(rider, vehicle_entity) || rider.has_indirect_passenger(vehicle_entity) {
            return false;
        }
        if !vehicle_entity.could_accept_passenger()
            || (!force
                && (!passenger.can_ride(vehicle.as_ref())
                    || !vehicle.can_add_passenger(passenger.as_ref())))
        {
            return false;
        }
        let revision = rider.riding_revision();
        let previous = rider.get_vehicle();
        let source = previous.as_ref().map(|source| source.get_entity());
        if let Some(source) = source
            && (std::ptr::eq(source, vehicle_entity)
                || !source.allow_dismount(rider, PassengerRemoval::Teleport))
        {
            return false;
        }
        let capacity = if force {
            usize::MAX
        } else {
            vehicle.max_passengers()
        };
        let target = vehicle.as_ref();
        vehicle_entity.attach_passenger(
            vehicle.clone(),
            passenger.clone(),
            capacity,
            PassengerMount::Gameplay,
            source.map(|source| (source, revision)),
            move || {
                force
                    || (passenger.can_ride(target) && target.can_add_passenger(passenger.as_ref()))
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn add_passenger_with_capacity(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
        capacity: usize,
    ) -> bool {
        passenger.on_started_riding();
        self.attach_passenger(
            vehicle,
            passenger,
            capacity,
            PassengerMount::Gameplay,
            None,
            || true,
        )
    }

    pub(crate) fn mount_transferred_player(
        &self,
        vehicle: Arc<dyn EntityBase>,
        player: &Arc<Player>,
        teleport_id: i32,
        revision: PassengerRevision,
        seat: &TransferredSeat,
    ) {
        let current = || {
            seat.current(self)
                && player.get_entity().passenger_revision() == revision
                && player.position_teleport_id.load(Ordering::Acquire) == teleport_id
        };
        // A forced group may exceed the normal seat count, but a new
        // occupant at the destination still consumes one of those seats.
        let capacity = vehicle.max_passengers().max(seat.order.len());
        if !current()
            || !self.could_accept_passenger()
            || !self.has_open_seat(player.as_ref(), capacity)
        {
            return;
        }
        player.on_started_riding();
        self.attach_passenger(
            vehicle,
            player.clone(),
            capacity,
            PassengerMount::Transfer(&seat.order),
            None,
            current,
        );
    }

    fn restore_player_passenger(
        &self,
        vehicle: Arc<dyn EntityBase>,
        player: &Arc<Player>,
        revision: u64,
        embedded: bool,
    ) -> bool {
        // Java forces the saved ride, bypassing ordinary boarding rules. Pumpkin
        // resolves a live UUID, so a different rider may already occupy the seat.
        let capacity = if embedded {
            usize::MAX
        } else {
            vehicle.max_passengers()
        };
        if self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
            >= capacity
            || player.get_entity().riding_revision() != revision
        {
            return false;
        }
        player.on_started_riding();
        self.attach_passenger(
            vehicle,
            player.clone(),
            capacity,
            PassengerMount::Restoration,
            None,
            || player.get_entity().riding_revision() == revision,
        )
    }

    /// Recheck both the shared riding rules and the interaction's own
    /// requirements after plugin callbacks, before changing either link.
    pub(crate) fn mount_vehicle_by_interaction(
        &self,
        player: &Arc<Player>,
        vehicle_available: impl Fn() -> bool,
    ) -> bool {
        let world = self.world.load_full();
        let Some(vehicle) = world.get_entity_by_id(self.entity_id) else {
            return false;
        };
        let Some(passenger) = world.get_player_by_id(player.entity_id()) else {
            return false;
        };
        let capacity = vehicle.max_passengers();
        let rider = player.get_entity();
        let eligible = || {
            !self.is_removed()
                && !rider.is_removed()
                && Arc::ptr_eq(&world, &self.world.load())
                && Arc::ptr_eq(&world, &rider.world.load())
                && player.can_use_entity(vehicle.as_ref())
                && player.can_ride(vehicle.as_ref())
                && vehicle.can_add_passenger(player.as_ref())
                && vehicle_available()
        };
        if !Arc::ptr_eq(&passenger, player) || !eligible() {
            return false;
        }

        let revision = rider.riding_revision();
        let position = rider.pos.load();
        let pose = rider.pose.load();
        let teleport = player.position_teleport_id.load(Ordering::Acquire);
        let previous = rider.get_vehicle();
        let source = previous.as_ref().map(|source| source.get_entity());
        if let Some(source) = source {
            if std::ptr::eq(source, self) {
                return false;
            }
            {
                let _commit = world
                    .riding_link_commits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !eligible()
                    || !self.can_attach_rider(&world, vehicle.as_ref(), rider)
                    || self
                        .passengers
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .len()
                        >= capacity
                {
                    return false;
                }
            }
            // Later mount vetoes can still abort the switch after the exit callbacks.
            if !source.allow_dismount(rider, PassengerRemoval::Dismount) {
                return false;
            }
        }
        passenger.on_started_riding();
        self.attach_passenger(
            vehicle.clone(),
            passenger,
            capacity,
            PassengerMount::Gameplay,
            source.map(|source| (source, revision)),
            || {
                eligible()
                    && rider.pos.load() == position
                    && rider.pose.load() == pose
                    && player.position_teleport_id.load(Ordering::Acquire) == teleport
            },
        )
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "riding entry points pass owned Arc handles"
    )]
    #[expect(
        clippy::too_many_lines,
        reason = "The riding transaction validates and commits both links under the same guards."
    )]
    fn attach_passenger(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
        capacity: usize,
        mount: PassengerMount<'_>,
        switch: Option<(&Self, u64)>,
        still_eligible: impl Fn() -> bool,
    ) -> bool {
        let passenger_entity = passenger.get_entity();
        if self.removal_reason.load().is_some()
            || passenger_entity.is_removed()
            || (switch.is_none() && passenger_entity.has_vehicle())
        {
            return false;
        }
        let riding_revision = switch.map_or_else(
            || passenger_entity.riding_revision(),
            |(_, revision)| revision,
        );
        if passenger_entity.riding_revision() != riding_revision {
            return false;
        }
        if !self.allow_mount(passenger_entity.entity_id) {
            return false;
        }
        let initial_pose = passenger_entity.pose.load();
        let stand = if initial_pose == EntityPose::Standing {
            false
        } else {
            // A mount listener can fill the last seat. Avoid requesting a pose
            // change for a rejected rider. Check again after the pose callback.
            if !self.has_open_seat(passenger.as_ref(), capacity)
                || passenger_entity.riding_revision() != riding_revision
                || !still_eligible()
            {
                return false;
            }
            passenger_entity.allow_pose_change(EntityPose::Standing)
        };

        let mob = passenger.get_mob().is_some();
        let approved_leash = if mob {
            let leash = passenger_entity
                .leashed_to
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(holder) = &leash {
                // A mount or pose listener may already have invalidated this attempt.
                // Ask for permission only for a viable ride, then recheck under the locks.
                if self.is_removed()
                    || passenger_entity.is_removed()
                    || passenger_entity.riding_revision() != riding_revision
                    || !self.has_open_seat(passenger.as_ref(), capacity)
                    || !self.can_attach_rider(
                        &self.world.load_full(),
                        vehicle.as_ref(),
                        passenger_entity,
                    )
                    || !still_eligible()
                    || !passenger_entity.fire_unleash_events(holder.upgrade().as_ref())
                {
                    return false;
                }
            }
            leash
        } else {
            None
        };
        let world = self.world.load_full();
        // Scoreboard packet callbacks may take the riding lock. Automatic boarding
        // reads the team rules first and retains the guard through the two-link commit.
        let boarding_scoreboard = if mount == PassengerMount::Automatic {
            let carrier_name = vehicle.get_scoreboard_name();
            let rider_name = passenger.get_scoreboard_name();
            let scoreboard = world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !living::is_allowed_by_team_rules(
                scoreboard.get_entity_team(&carrier_name),
                scoreboard.get_entity_team(&rider_name),
            ) {
                return false;
            }
            Some(scoreboard)
        } else {
            None
        };
        let riding_links = world
            .riding_link_commits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !still_eligible() || !self.can_attach_rider(&world, vehicle.as_ref(), passenger_entity) {
            return false;
        }
        // Only a switch holds two carrier lists, and switches share the world commit lock.
        let mut source_passengers = switch.map(|(source, _)| {
            source
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let mut passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // World removal marks the vehicle before taking its passenger snapshot.
        if self.removal_reason.load().is_some() || passengers.len() >= capacity {
            return false;
        }
        // Leash writers also take the leash lock before checking the riding link.
        let mut leash = mob.then(|| {
            passenger_entity
                .leashed_to
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let Some(current) = leash.as_deref().and_then(Option::as_ref)
            && !approved_leash
                .as_ref()
                .is_some_and(|approved| Weak::ptr_eq(current, approved))
        {
            return false;
        }
        let mut rider_vehicle = passenger_entity
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if passenger_entity.is_removed()
            || !Arc::ptr_eq(&world, &passenger_entity.world.load())
            || (matches!(mount, PassengerMount::Transfer(_)) && !still_eligible())
            || (mount == PassengerMount::Restoration
                && !passenger
                    .get_player()
                    .is_some_and(|player| player.restoring_vehicle(self.entity_uuid)))
            || passenger.get_player().is_some_and(Player::leaving_world)
            || passenger_entity.riding_revision.load(Relaxed) != riding_revision
            || match (switch, rider_vehicle.as_ref().and_then(Weak::upgrade)) {
                (None, None) => false,
                (Some((source, _)), Some(current)) => {
                    !std::ptr::eq(source, current.get_entity())
                        || source.is_removed()
                        || !Arc::ptr_eq(&world, &source.world.load())
                }
                _ => true,
            }
        {
            return false;
        }
        let source_update = if let Some(source_passengers) = source_passengers.as_mut() {
            let Some(index) = source_passengers
                .iter()
                .position(|current| Arc::ptr_eq(current, &passenger))
            else {
                return false;
            };
            let previous_first = source_passengers
                .first()
                .map(|first| first.get_entity().entity_id);
            if let Some((source, _)) = switch {
                source.record_outgoing_ride(
                    passenger.as_ref(),
                    riding_revision,
                    passenger_entity.pos.load(),
                );
            }
            source_passengers.remove(index);
            passenger.on_stopped_riding();
            passenger_entity.riding_cooldown.store(60, Relaxed);
            let ids = source_passengers
                .iter()
                .map(|p| VarInt(p.get_entity().entity_id))
                .collect::<Vec<_>>();
            Some((
                ids,
                previous_first,
                world
                    .entity_tracker
                    .begin_unlink(passenger_entity.entity_id),
            ))
        } else {
            None
        };
        let released = leash.as_mut().and_then(|current| {
            current
                .is_some()
                .then(|| passenger_entity.replace_leash_holder(current, None))
                .flatten()
        });
        let stand = stand && passenger_entity.pose.load() == initial_pose;
        if stand {
            passenger_entity.pose.store(EntityPose::Standing);
        }
        // Once the link is visible, a newer teleport must win over seat placement,
        // including on the first mount and during pose callbacks.
        let java_placement_baseline = passenger
            .get_player()
            .filter(|player| player.client.java().is_some())
            .map(Self::java_rider_placement_baseline);
        passenger_entity.riding.store(true, Ordering::Release);
        *rider_vehicle = Some(Arc::downgrade(&vehicle));
        if let Some(player) = passenger.get_player() {
            player.clear_pending_vehicle();
        }
        passenger_entity.init_bedrock_flags();
        passenger_entity
            .bedrock_flags
            .fetch_or(1i64 << entity_data_flag::RIDING, Ordering::Relaxed);
        let first_passenger = passengers.is_empty();
        let order: &[uuid::Uuid] = match mount {
            PassengerMount::Transfer(order) => order,
            _ => &[],
        };
        let displaced_driver = Self::insert_passenger(&mut passengers, &passenger, order);
        let riding_revision = passenger_entity
            .riding_revision
            .fetch_add(1, Ordering::Release)
            .wrapping_add(1);
        drop(rider_vehicle);
        drop(passengers);
        drop(source_passengers);
        drop(riding_links);
        drop(boarding_scoreboard);
        drop(leash);

        if let Some(holder) = released {
            passenger_entity.finish_leash_removal(&holder);
            passenger_entity.spawn_at_location(ItemStack::new(1, &pumpkin_data::item::Item::LEAD));
        }

        debug_assert_eq!(switch.is_some(), source_update.is_some());
        if let (Some((source, _)), Some((ids, previous_first, dispatch))) = (switch, source_update)
        {
            if let Some(source_vehicle) = world.get_entity_by_id(source.entity_id)
                && std::ptr::eq(source_vehicle.get_entity(), source)
            {
                source_vehicle.on_passenger_removed(passenger.as_ref(), ids.is_empty());
            }
            source.finish_passenger_switch_exit(
                &world,
                passenger.as_ref(),
                &ids,
                previous_first,
                riding_revision,
                dispatch,
            );
        }

        self.finish_passenger_mount(
            vehicle.as_ref(),
            passenger.as_ref(),
            &world,
            CommittedPassengerMount {
                revision: riding_revision,
                first_passenger,
                stood: stand,
                displaced_driver,
                java_placement_baseline,
            },
            mount,
        )
    }

    fn insert_passenger(
        passengers: &mut Vec<Arc<dyn EntityBase>>,
        passenger: &Arc<dyn EntityBase>,
        order: &[uuid::Uuid],
    ) -> Option<i32> {
        // Restore the original order across player and mob arrivals. A
        // newcomer has no place in that order, so normal driver priority applies.
        let passenger_entity = passenger.get_entity();
        let insert_at = if passenger.get_player().is_some()
            && passengers.first().is_some_and(|first| {
                first.get_player().is_none() && !order.contains(&first.get_entity().entity_uuid)
            }) {
            0
        } else if let Some(index) = order
            .iter()
            .position(|id| *id == passenger_entity.entity_uuid)
        {
            passengers
                .iter()
                .position(|other| order[index + 1..].contains(&other.get_entity().entity_uuid))
                .unwrap_or(passengers.len())
        } else {
            passengers.len()
        };
        let displaced_driver = passengers
            .first()
            .filter(|_| insert_at == 0)
            .map(|first| first.get_entity().entity_id);
        passengers.insert(insert_at, passenger.clone());
        displaced_driver
    }

    /// Complete the mount before publishing its passenger list. Callbacks may replace the link.
    fn finish_passenger_mount(
        &self,
        vehicle: &dyn EntityBase,
        passenger: &dyn EntityBase,
        world: &Arc<World>,
        committed: CommittedPassengerMount,
        mount: PassengerMount<'_>,
    ) -> bool {
        let CommittedPassengerMount {
            revision,
            first_passenger,
            stood,
            displaced_driver,
            java_placement_baseline,
        } = committed;
        let rider = passenger.get_entity();
        // The pose was committed before releasing the riding locks. Refresh it even
        // if the mount completion loses ownership of the attachment in the meantime.
        let synced_pose = stood && rider.pose.load() == EntityPose::Standing;
        if synced_pose {
            rider.sync_pose(EntityPose::Standing);
        }
        let publish_pose = || {
            if synced_pose
                && !rider.is_removed()
                && Arc::ptr_eq(world, &rider.world.load())
                && rider.pose.load() == EntityPose::Standing
            {
                rider.send_bedrock_pose(world, EntityPose::Standing);
            }
        };
        let still_boarded = || {
            !self.is_removed()
                && !rider.is_removed()
                && rider.riding_revision() == revision
                && Arc::ptr_eq(world, &self.world.load())
                && Arc::ptr_eq(world, &rider.world.load())
        };
        if !still_boarded() {
            publish_pose();
            return false;
        }
        let vehicle_mount = self.is_boat_or_minecart();
        let java_placement = passenger.get_player().zip(java_placement_baseline);
        vehicle.on_passenger_added(passenger, first_passenger);
        if !still_boarded() {
            publish_pose();
            return false;
        }
        // Java restores a save or a cross-dimension seat with sendEventAndTriggers=false.
        if matches!(mount, PassengerMount::Gameplay | PassengerMount::Automatic) {
            world.emit_game_event_with_context(
                GameEvent::EntityMount.name(),
                self.pos.load(),
                &crate::world::game_event::GameEventContext::new(Some(passenger), None),
            );
            if still_boarded() {
                self.notify_started_riding(world, &still_boarded);
            }
        }
        publish_pose();

        if !vehicle_mount && java_placement.is_none() && still_boarded() {
            position_rider(vehicle, passenger);
        }
        rider.send_bedrock_riding_flags(passenger, revision);
        if let Some((player, (before_mount, teleport_count))) = java_placement {
            Self::place_java_rider(
                vehicle,
                passenger,
                player,
                before_mount,
                teleport_count,
                &still_boarded,
            );
        }
        if !still_boarded() {
            return false;
        }
        self.publish_passenger_mount(world, passenger, displaced_driver) && still_boarded()
    }

    fn publish_passenger_mount(
        &self,
        world: &World,
        passenger: &dyn EntityBase,
        displaced_driver: Option<i32>,
    ) -> bool {
        let rider = passenger.get_entity();
        let passenger_ids: Vec<_> = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|passenger| VarInt(passenger.get_entity().entity_id))
            .collect();
        let Some(index) = passenger_ids.iter().position(|id| id.0 == rider.entity_id) else {
            return false;
        };
        let be_link =
            self.bedrock_passenger_link(rider.entity_id, if index == 0 { 1 } else { 2 }, true);
        let changed_role = displaced_driver.map(|id| self.bedrock_passenger_link(id, 2, false));
        self.send_passenger_update(
            world,
            passenger.get_player(),
            &passenger_ids,
            &[Some(be_link), changed_role],
            None,
        );
        true
    }

    fn java_rider_placement_baseline(player: &Player) -> (Vector3<f64>, i32) {
        (
            player.get_entity().pos.load(),
            player.position_teleport_id.load(Ordering::Acquire),
        )
    }

    fn place_java_rider(
        vehicle: &dyn EntityBase,
        passenger: &dyn EntityBase,
        player: &Player,
        before_mount: Vector3<f64>,
        teleport_count: i32,
        still_boarded: &impl Fn() -> bool,
    ) {
        let Some(client) = player.client.java() else {
            return;
        };
        let rider = passenger.get_entity();
        let Some(commit) = prepare_rider_position(vehicle, passenger) else {
            return;
        };
        let mut awaiting = player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !still_boarded() || rider.pos.load() != before_mount {
            return;
        }
        if player.position_teleport_id.load(Ordering::Acquire) != teleport_count {
            return;
        }
        let Some(SeatCommit {
            position: seat,
            old_block: old,
            revision,
            riders,
        }) = commit()
        else {
            return;
        };
        let id = VarInt(player.next_riding_teleport_id());
        *awaiting = Some((id, seat));
        rider.velocity.store(Vector3::default());
        rider.movement.store(Vector3::default());
        drop(riders);
        drop(awaiting);
        if let Some(old) = old
            && let Some(behavior) = &rider.behavior
        {
            behavior.on_position_changed(rider, old);
        }

        let position_is_current = || {
            still_boarded()
                && rider.pos.load() == seat
                && player.teleport_id_count.load(Ordering::Acquire) == id.0
        };
        if position_is_current() {
            vehicle.on_rider_positioned(passenger);
        }
        if position_is_current() {
            rider.set_rotation(rider.yaw.load(), rider.pitch.load());
        }

        let (yaw, pitch, relatives) = if player.needs_legacy_rotation() {
            let (yaw, pitch) = player.position_look();
            (yaw, pitch, vec![])
        } else {
            (0.0, 0.0, vec![PositionFlag::YRot, PositionFlag::XRot])
        };
        let packet =
            CPlayerPosition::new(id, seat, Vector3::new(0.0, 0.0, 0.0), yaw, pitch, relatives);
        if !position_is_current()
            || !client.try_send_riding_position(
                &packet,
                player,
                before_mount,
                revision,
                crate::net::java::RidingPosition::Seat,
            )
        {
            let mut awaiting = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            player.finish_riding_teleport(&mut awaiting, id, None);
        }
    }

    /// Commits a contact after synchronous mount callbacks. The contact predicate must not dispatch
    /// callbacks or acquire the scoreboard or riding locks, which are held during its recheck.
    pub(crate) fn board_vehicle_contact(
        &self,
        vehicle: &Arc<dyn EntityBase>,
        passenger: &Arc<dyn EntityBase>,
        capacity: usize,
        still_current: &dyn Fn() -> bool,
        in_contact: impl Fn() -> bool,
    ) -> bool {
        passenger.on_started_riding();
        self.attach_passenger(
            vehicle.clone(),
            passenger.clone(),
            capacity,
            PassengerMount::Automatic,
            None,
            || still_current() && passenger.can_ride(vehicle.as_ref()) && in_contact(),
        )
    }

    // Called under the world's commit lock. Only additions can introduce a cycle.
    fn can_attach_rider(&self, world: &Arc<World>, vehicle: &dyn EntityBase, rider: &Self) -> bool {
        self.could_accept_passenger() && self.can_link_rider(world, vehicle, rider)
    }

    fn can_link_rider(&self, world: &Arc<World>, vehicle: &dyn EntityBase, rider: &Self) -> bool {
        if self.transferring_riders.load(Ordering::Acquire)
            || rider.transferring_riders.load(Ordering::Acquire)
            || !std::ptr::eq(vehicle.get_entity(), self)
            || std::ptr::eq(self, rider)
            || !Arc::ptr_eq(world, &self.world.load())
            || !Arc::ptr_eq(world, &rider.world.load())
        {
            return false;
        }
        !rider.has_indirect_passenger(self)
    }

    fn allow_mount(&self, passenger_id: i32) -> bool {
        let mut mount_event =
            crate::plugin::api::events::entity::entity_mount::EntityMountEvent::new(
                passenger_id,
                self.entity_id,
            );
        let mut vehicle_enter =
            crate::plugin::api::events::vehicle::vehicle_enter::VehicleEnterEvent::new(
                self.entity_id,
                passenger_id,
            );
        if let Some(server) = self.world.load().server.upgrade() {
            mount_event = server.plugin_manager.fire_blocking(&server, mount_event);
            vehicle_enter = server.plugin_manager.fire_blocking(&server, vehicle_enter);
        }
        !mount_event.cancelled && !vehicle_enter.cancelled
    }

    fn player_passengers(&self) -> Vec<(Arc<dyn EntityBase>, u64)> {
        self.get_indirect_passengers()
            .filter(|rider| rider.get_player().is_some())
            .map(|rider| {
                let revision = rider.get_entity().riding_revision();
                (rider, revision)
            })
            .collect()
    }

    // ServerPlayer.saveParentVehicle counts all players below the root, but
    // stores the UUID of the carrier immediately under the player.
    fn sole_player_attachment(&self, player: &Player) -> Option<Uuid> {
        let root = self.get_root_vehicle();
        let root = root.as_ref().map_or(self, |vehicle| vehicle.get_entity());
        let players = root.player_passengers();
        match players.as_slice() {
            [(rider, _)] if rider.get_player().is_some_and(|p| std::ptr::eq(p, player)) => {
                Some(self.entity_uuid)
            }
            _ => None,
        }
    }

    fn notify_started_riding(&self, world: &Arc<World>, still_boarded: &dyn Fn() -> bool) {
        use crate::entity::player::advancement::trigger::AdvancementTrigger;

        for (rider, revision) in self.player_passengers() {
            if !still_boarded() {
                break;
            }
            let entity = rider.get_entity();
            if !entity.is_removed()
                && Arc::ptr_eq(world, &entity.world.load())
                && entity.riding_revision() == revision
                && let Some(player) = rider.get_player()
                && let Some(vehicle) = entity.get_vehicle()
            {
                let carrier = vehicle.get_entity();
                let passenger_types = carrier
                    .passengers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .map(|passenger| {
                        format!(
                            "minecraft:{}",
                            passenger.get_entity().entity_type.resource_name
                        )
                    })
                    .collect();
                if entity.riding_revision() == revision && entity.rides_through(self.entity_id) {
                    player.trigger_advancement(AdvancementTrigger::StartedRiding {
                        vehicle_type: Some(format!(
                            "minecraft:{}",
                            carrier.entity_type.resource_name
                        )),
                        passenger_types,
                    });
                }
            }
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "callers pass owned Arc for vehicle and passenger"
    )]
    pub fn add_passenger_silently(
        &self,
        vehicle: Arc<dyn EntityBase>,
        passenger: Arc<dyn EntityBase>,
    ) {
        self.restore_passenger_link(&vehicle, &passenger, None, || true);
    }

    fn restore_passenger_link(
        &self,
        vehicle: &Arc<dyn EntityBase>,
        passenger: &Arc<dyn EntityBase>,
        seat: Option<&TransferredSeat>,
        current: impl Fn() -> bool,
    ) {
        if !current() || !self.could_accept_passenger() {
            return;
        }
        let rider = passenger.get_entity();
        let capacity = seat.map_or(usize::MAX, |seat| {
            vehicle.max_passengers().max(seat.order.len())
        });
        passenger.on_started_riding();
        let world = self.world.load_full();
        let riding_links = world
            .riding_link_commits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.can_link_rider(&world, vehicle.as_ref(), rider) {
            return;
        }
        let mut passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut rider_vehicle = rider
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_removed()
            || passengers.len() >= capacity
            || !current()
            || rider.is_removed()
            || !Arc::ptr_eq(&world, &rider.world.load())
            || passenger.get_player().is_some_and(Player::leaving_world)
            || rider_vehicle.as_ref().and_then(Weak::upgrade).is_some()
        {
            return;
        }
        rider.riding.store(true, Ordering::Release);
        *rider_vehicle = Some(Arc::downgrade(vehicle));
        if let Some(player) = passenger.get_player() {
            player.clear_pending_vehicle();
        }
        rider.init_bedrock_flags();
        rider
            .bedrock_flags
            .fetch_or(1i64 << entity_data_flag::RIDING, Relaxed);
        let committed = rider
            .riding_revision
            .fetch_add(1, Ordering::Release)
            .wrapping_add(1);
        let order: &[uuid::Uuid] = seat.map_or(&[], |seat| &seat.order);
        let displaced = Self::insert_passenger(&mut passengers, passenger, order);
        drop(rider_vehicle);
        drop(passengers);
        drop(riding_links);
        // Deferred riders join an already published vehicle. Notify its
        // viewers without firing gameplay events for a new mount.
        if seat.is_some() {
            rider.send_bedrock_riding_flags(passenger.as_ref(), committed);
            if rider.riding_revision() == committed && !self.is_removed() && !rider.is_removed() {
                self.publish_passenger_mount(&world, passenger.as_ref(), displaced);
            }
        }
    }

    fn write_passengers(&self, nbt: &mut NbtCompound) {
        let passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let passengers: Vec<NbtTag> = passengers
            .iter()
            .filter(|passenger| {
                passenger.get_player().is_none() && !passenger.get_entity().is_removed()
            })
            .map(|passenger| {
                let mut tag = NbtCompound::new();
                passenger.write_nbt(&mut tag);
                NbtTag::Compound(tag)
            })
            .collect();
        if !passengers.is_empty() {
            nbt.put_list("Passengers", passengers);
        }
    }

    fn record_outgoing_ride(
        &self,
        passenger: &dyn EntityBase,
        revision: u64,
        position: Vector3<f64>,
    ) {
        if self.riding_statistic().is_some()
            && let Some(client) = passenger
                .get_player()
                .and_then(|player| player.client.java())
        {
            client.record_vehicle_ride_end(revision, position);
        }
    }

    /// Cut only edges incident on a rejected saved instance. Its children
    /// can still enter the world with their own passenger trees.
    pub(crate) fn unlink_rejected_load(&self) {
        if let Some(parent) = self.get_vehicle() {
            parent.get_entity().detach_passenger(self.entity_id, None);
        }
        for child in self.passenger_snapshot() {
            self.detach_passenger(child.get_entity().entity_id, None);
        }
    }

    pub(crate) fn remove_passenger_on_disconnect(&self, passenger_id: i32) {
        self.detach_passenger(passenger_id, None);
    }

    fn detach_passenger(
        &self,
        passenger_id: i32,
        disconnect: Option<&Player>,
    ) -> Option<player::VehicleTransfer> {
        self.detach_passenger_if_current(passenger_id, disconnect, None, &|| true)?
            .1
    }

    fn detach_passenger_if_current(
        &self,
        passenger_id: i32,
        disconnect: Option<&Player>,
        expected_revision: Option<u64>,
        carrier_current: &dyn Fn() -> bool,
    ) -> Option<(u64, Option<player::VehicleTransfer>)> {
        let world = self.world.load_full();
        // Serialize the ownership decision and unlink across simultaneous
        // disconnects, including riders on different seats in the same tree.
        let commit = world
            .riding_link_commits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !carrier_current() {
            return None;
        }
        let attachment = disconnect.and_then(Player::capture_vehicle);
        let mut passengers = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(revision) = expected_revision
            && !passengers.iter().any(|passenger| {
                let rider = passenger.get_entity();
                rider.entity_id == passenger_id && rider.riding_revision() == revision
            })
        {
            return None;
        }
        let previous_first = passengers.first().map(|p| p.get_entity().entity_id);
        let mut dispatch = None;
        let detached = passengers
            .iter()
            .position(|passenger| passenger.get_entity().entity_id == passenger_id)
            .and_then(|index| {
                let passenger = passengers.remove(index);
                let rider = passenger.get_entity();
                let mut vehicle = rider
                    .vehicle
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let carrier = vehicle
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .filter(|current| std::ptr::eq(current.get_entity(), self))?;
                dispatch = world.entity_tracker.begin_unlink(passenger_id);
                self.record_outgoing_ride(
                    passenger.as_ref(),
                    rider.riding_revision(),
                    rider.pos.load(),
                );
                if let Some(player) = disconnect {
                    player.save_disconnected_vehicle(attachment);
                }
                *vehicle = None;
                rider
                    .bedrock_flags
                    .fetch_and(!(1i64 << entity_data_flag::RIDING), Relaxed);
                let revision = rider
                    .riding_revision
                    .fetch_add(1, Ordering::Release)
                    .wrapping_add(1);
                rider.riding.store(false, Ordering::Release);
                // A viewer may have paired the rider before its carrier was
                // registered. The next tracker flush must clear that riding bit.
                rider.bedrock_flags_dirty.store(true, Ordering::Release);
                let origin = passenger
                    .get_player()
                    .map(|player| player::VehicleTransfer::capture(player, &world, revision));
                drop(vehicle);
                Some((passenger, carrier, revision, origin))
            });

        let passenger_ids: Vec<VarInt> = passengers
            .iter()
            .map(|passenger| VarInt(passenger.get_entity().entity_id))
            .collect();
        drop(passengers);
        drop(commit);

        let result = detached.map(|(passenger, carrier, revision, origin)| {
            if let Some(player) = disconnect {
                player.freeze_disconnected_vehicle();
            }
            passenger.on_stopped_riding();
            carrier.on_passenger_removed(passenger.as_ref(), passenger_ids.is_empty());
            self.clear_bedrock_boat_seat(passenger.as_ref(), revision);
            (revision, origin)
        });
        let links = self.bedrock_links_after_removal(passenger_id, previous_first, &passenger_ids);
        self.send_passenger_update(&world, None, &passenger_ids, &links, dispatch);
        result
    }

    pub(crate) fn bedrock_passenger_link(
        &self,
        passenger_id: i32,
        link_type: u8,
        rider_initiated: bool,
    ) -> CSetActorLink {
        CSetActorLink {
            link: ActorLink {
                ridden_unique_id: VarLong(i64::from(self.entity_id)),
                rider_unique_id: VarLong(i64::from(passenger_id)),
                link_type,
                immediate: true,
                rider_initiated,
                vehicle_angular_velocity: 0.0,
            },
        }
    }

    fn bedrock_links_after_removal(
        &self,
        passenger_id: i32,
        previous_first: Option<i32>,
        ids: &[VarInt],
    ) -> [Option<CSetActorLink>; 2] {
        let unlink = self.bedrock_passenger_link(passenger_id, 0, false);
        let promotion = ids
            .first()
            .filter(|_| previous_first == Some(passenger_id))
            .map(|first| self.bedrock_passenger_link(first.0, 1, false));
        [Some(unlink), promotion]
    }

    fn bedrock_boat_player_seat(
        &self,
        passengers: &[Arc<dyn EntityBase>],
        rider_id: i32,
    ) -> Option<(Arc<dyn EntityBase>, Vector3<f32>, u64)> {
        let (index, rider) = passengers
            .iter()
            .enumerate()
            .find(|(_, rider)| rider.get_entity().entity_id == rider_id)?;
        let player = rider.get_player()?;
        let rider_entity = player.get_entity();
        let carrier = rider_entity.get_vehicle()?;
        if self.is_removed()
            || rider_entity.is_removed()
            || !std::ptr::eq(carrier.get_entity(), self)
        {
            return None;
        }
        let [_, seat_y, seat_x] =
            vehicle::boat::local_passenger_seat(self.entity_type, player, index, passengers.len())?;
        let (attachments, scale) = attachments_of(player);
        // Bedrock references both actors at their network origins. Boat yaw is
        // projected 90 degrees from Java, so the fore-aft offset uses Bedrock X.
        let y = seat_y - attachments.vehicle[1] * scale + player.bedrock_y_offset()
            - carrier.bedrock_y_offset();
        Some((
            rider.clone(),
            Vector3::new(seat_x as f32, y as f32, 0.0),
            rider_entity.riding_revision(),
        ))
    }

    fn bedrock_boat_seat_data(offset: Option<Vector3<f32>>) -> SyncedActorDataList {
        let mut data = SyncedActorDataList::new();
        let mounted = offset.is_some();
        data.set(
            entity_data_key::SEAT_OFFSET,
            MetadataValue::Vec3(offset.unwrap_or_default()),
        );
        data.set(
            entity_data_key::SEAT_LOCK_PASSENGER_ROTATION,
            MetadataValue::Byte(i8::from(mounted)),
        );
        data.set(
            entity_data_key::SEAT_LOCK_PASSENGER_ROTATION_DEGREES,
            MetadataValue::Float(if mounted { 90.0 } else { 0.0 }),
        );
        data.set(
            entity_data_key::SEAT_ROTATION_OFFSET,
            MetadataValue::Byte(i8::from(mounted)),
        );
        data.set(
            entity_data_key::SEAT_ROTATION_OFFSET_DEGREES,
            MetadataValue::Float(if mounted { -90.0 } else { 0.0 }),
        );
        data
    }

    fn clear_bedrock_boat_seat(&self, rider: &dyn EntityBase, revision: u64) {
        if self.entity_type.boat.is_none() || rider.get_player().is_none() {
            return;
        }
        let rider = rider.get_entity();
        let world = rider.world.load_full();
        let lock_if_cleared = || {
            let current = rider
                .vehicle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (!rider.is_removed()
                && rider.riding_revision() == revision
                && current
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_none_or(|vehicle| vehicle.get_entity().entity_type.boat.is_none()))
            .then_some(current)
        };
        if lock_if_cleared().is_some() {
            rider.send_guarded_bedrock_actor_data(
                &world,
                Self::bedrock_boat_seat_data(None),
                lock_if_cleared,
            );
        }
    }

    pub(crate) fn send_bedrock_boat_seats<'a, T>(
        &'a self,
        world: &World,
        recipient: &Player,
        visible_ids: &[VarInt],
        lock_current: &impl Fn(
            Option<i32>,
            bool,
        )
            -> Option<(T, std::sync::MutexGuard<'a, Vec<Arc<dyn EntityBase>>>)>,
    ) {
        if self.entity_type.boat.is_none() {
            return;
        }
        for &VarInt(rider_id) in visible_ids {
            // The passenger list pins the seat while its helper reads the rider's
            // vehicle. The snapshot must not already hold that vehicle mutex.
            let seat = lock_current(Some(rider_id), false)
                .and_then(|(_, current)| self.bedrock_boat_player_seat(&current, rider_id));
            let Some((rider, offset, revision)) = seat else {
                continue;
            };
            let data = CSetActorData {
                target_runtime_id: VarULong(rider_id as u64),
                actor_data: Self::bedrock_boat_seat_data(Some(offset)),
                synced_properties: PropertySyncData::default(),
                tick: VarULong(0),
            };
            rider.get_entity().send_guarded_bedrock_actor_data_packet(
                world,
                recipient,
                &data,
                || {
                    let (session, current) = lock_current(Some(rider_id), false)?;
                    let (active, new_offset, new_revision) =
                        self.bedrock_boat_player_seat(&current, rider_id)?;
                    (Arc::ptr_eq(&active, &rider)
                        && new_offset == offset
                        && new_revision == revision)
                        .then_some((session, current))
                },
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Both editions share the pairing snapshot and observer guards."
    )]
    pub(crate) fn send_passenger_update_to_if<'a, 'b, T>(
        &'a self,
        world: &World,
        viewer: &crate::world::entity_tracker::TrackingViewer,
        ids: &[VarInt],
        visible_ids: &[VarInt],
        links: impl Iterator<Item = &'b CSetActorLink>,
        lock_current: impl Fn(
            Option<i32>,
            bool,
        )
            -> Option<(T, std::sync::MutexGuard<'a, Vec<Arc<dyn EntityBase>>>)>,
        java_session_current: impl FnOnce() -> bool + Send + 'static,
    ) {
        let recipient = viewer.player.as_ref();
        let in_world = || {
            std::ptr::eq(recipient.world().as_ref(), world)
                && std::ptr::eq(self.world.load().as_ref(), world)
        };
        if let Some(client) = recipient.client.java()
            && let Ok(data) =
                client.serialize_packet(&CSetPassengers::new(VarInt(self.entity_id), visible_ids))
        {
            // The Java writer runs listeners in FIFO order. Queue the snapshot
            // under its guards so later link changes cannot overtake it.
            if let Some((_session, current)) = lock_current(None, true)
                && in_world()
                && current
                    .iter()
                    .map(|p| VarInt(p.get_entity().entity_id))
                    .eq(ids.iter().copied())
            {
                use pumpkin_protocol::{packet::MultiVersionJavaPacket, ser::NetworkReadExt};

                let carrier_id = self.entity_id;
                let world = Arc::downgrade(&self.world.load());
                let version = client.version.load();
                let ids = ids.to_vec();
                client.try_enqueue_projected(data, move |frames| {
                    // The committed primary precedes any nested update in the FIFO.
                    // A listener can also replay a cancelled list as an extra.
                    let visible = java_session_current();
                    if !visible {
                        frames.packet = None;
                    }
                    if frames.extras.is_empty() {
                        return;
                    }
                    let current = visible
                        && world.upgrade().is_some_and(|world| {
                            let Some(carrier) = world.get_entity_by_id(carrier_id) else {
                                // A despawn can still publish the final unlink.
                                return ids.is_empty();
                            };
                            carrier
                                .get_entity()
                                .passengers
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .iter()
                                .map(|rider| VarInt(rider.get_entity().entity_id))
                                .eq(ids)
                        });
                    if current {
                        return;
                    }
                    frames.extras.retain(|frame| {
                        let mut payload = frame.as_ref();
                        !(payload
                            .get_var_int()
                            .is_ok_and(|id| id.0 == CSetPassengers::to_id(version))
                            && payload.get_var_int().is_ok_and(|id| id.0 == carrier_id))
                    });
                });
            }
        } else if let Some(client) = recipient.client.bedrock() {
            self.send_bedrock_boat_seats(world, recipient, visible_ids, &lock_current);
            for link in links {
                crate::world::entity_tracker::TrackedEntity::send_live_link(
                    client,
                    viewer,
                    self,
                    link,
                    None,
                    || {
                        let guards =
                            lock_current(i32::try_from(link.link.rider_unique_id.0).ok(), true)?;
                        in_world().then_some(guards)
                    },
                );
            }
        }
    }

    fn send_passenger_update(
        &self,
        world: &World,
        direct_recipient: Option<&Player>,
        ids: &[VarInt],
        links: &[Option<CSetActorLink>],
        dispatch: Option<UnlinkDispatch<'_>>,
    ) {
        // The tracker publishes the current relationship after spawn, including
        // mounts committed before registration. Never send an unknown vehicle ID.
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(self.entity_id)
            && std::ptr::eq(tracked.entity.get_entity(), self)
        {
            tracked.broadcast_passenger_update(direct_recipient, ids, links, dispatch.is_some());
        }
        if let Some(dispatch) = dispatch {
            dispatch.drain();
        }
    }

    pub fn remove_passenger_sync(&self, passenger_id: i32) {
        self.remove_passenger_on_disconnect(passenger_id);
    }

    pub fn remove_passenger(&self, passenger_id: i32) -> bool {
        self.remove_passenger_internal(passenger_id, PassengerRemoval::Dismount, None)
    }

    pub(crate) fn remove_passenger_after_growth(
        &self,
        passenger_id: i32,
        still_outgrew_boat: impl FnOnce() -> bool,
    ) {
        self.remove_passenger_validated(
            passenger_id,
            PassengerRemoval::Dismount,
            None,
            &|| true,
            still_outgrew_boat,
        );
    }

    /// Removes a passenger without repositioning it, because it is about to be teleported.
    pub fn remove_passenger_before_teleport(&self, passenger_id: i32) -> bool {
        self.remove_passenger_internal(passenger_id, PassengerRemoval::Teleport, None);
        !self.has_passenger(passenger_id)
    }

    pub(crate) fn remove_passenger_after_vehicle_removal(&self, passenger_id: i32) {
        self.remove_passenger_internal(passenger_id, PassengerRemoval::VehicleRemoved, None);
    }

    /// Eject the original seats in reverse order. The result indicates whether
    /// the carrier stayed current, even if a plugin vetoed an individual exit.
    pub(crate) fn eject_passengers(&self) -> bool {
        let world = self.world.load_full();
        let position = self.pos.load();
        let epoch = self.vehicle_motion_epoch();
        let still_current = || {
            !self.is_removed()
                && self.pos.load() == position
                && self.vehicle_motion_epoch() == epoch
                && Arc::ptr_eq(&world, &self.world.load())
        };
        let passengers: Vec<_> = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .rev()
            .map(|passenger| {
                let rider = passenger.get_entity();
                (rider.entity_id, rider.riding_revision())
            })
            .collect();
        for (id, revision) in passengers {
            if !still_current() {
                return false;
            }
            self.remove_passenger_internal(id, PassengerRemoval::Dismount, Some(revision));
        }
        still_current()
    }

    fn allow_dismount(&self, rider: &Self, reason: PassengerRemoval) -> bool {
        // A listener can request another exit while the old attachment is still live.
        // The outer dispatch owns vetoable exits. Mandatory removal can unlink the
        // rider during the callback without dispatching the same exit events again.
        if rider.dispatching_exit.swap(true, Ordering::AcqRel) {
            return reason == PassengerRemoval::VehicleRemoved;
        }
        let _dispatch = RidingGuard(&rider.dispatching_exit);
        let passenger_id = rider.entity_id;
        let mut dismount_event =
            crate::plugin::api::events::entity::entity_dismount::EntityDismountEvent::new(
                passenger_id,
                self.entity_id,
            );
        let mut vehicle_exit =
            crate::plugin::api::events::vehicle::vehicle_exit::VehicleExitEvent::new(
                self.entity_id,
                passenger_id,
            );
        if let Some(server) = self.world.load().server.upgrade() {
            dismount_event = server.plugin_manager.fire_blocking(&server, dismount_event);
            vehicle_exit = server.plugin_manager.fire_blocking(&server, vehicle_exit);
        }
        reason == PassengerRemoval::VehicleRemoved
            || !(dismount_event.cancelled || vehicle_exit.cancelled)
    }

    fn commit_dismount_position(
        player: &Player,
        id: VarInt,
        revision: u64,
        before: Vector3<f64>,
        position: Vector3<f64>,
    ) -> bool {
        let rider = player.get_entity();
        let target = rider
            .behavior
            .as_ref()
            .map_or(position, |behavior| behavior.position(rider, position));
        // Use the same starting position for preparation and the guarded commit.
        let update = rider.prepare_position_from(before, target, true);
        // Keep the reservation through the position write. Packet callbacks run after release.
        let mut awaiting = player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let vehicle = rider
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if player.teleport_id_count.load(Ordering::Acquire) != id.0
            || awaiting.as_ref().is_none_or(|(pending, _)| *pending != id)
            || rider.riding_revision() != revision
            || rider.pos.load() != before
            || rider.is_removed()
        {
            return false;
        }
        if let Some((_, target)) = awaiting.as_mut() {
            *target = position;
        }
        if player.riding_teleport.load() == player::RidingTeleport::PlacingExit {
            player
                .riding_teleport
                .store(player::RidingTeleport::Provisional);
        }
        let old = update.map(|apply| apply());
        drop(vehicle);
        drop(awaiting);
        if let Some(old) = old
            && let Some(behavior) = &rider.behavior
        {
            behavior.on_position_changed(rider, old);
        }
        true
    }

    fn finish_passenger_switch_exit(
        &self,
        world: &World,
        rider: &dyn EntityBase,
        ids: &[VarInt],
        previous_first: Option<i32>,
        revision: u64,
        dispatch: Option<UnlinkDispatch<'_>>,
    ) {
        let rider_entity = rider.get_entity();
        if std::ptr::eq(world, rider_entity.world.load().as_ref())
            && rider_entity
                .removal_reason
                .load()
                .is_none_or(|reason| reason.should_destroy())
        {
            world.emit_game_event_with_context(
                GameEvent::EntityDismount.name(),
                self.pos.load(),
                &crate::world::game_event::GameEventContext::new(Some(rider), None),
            );
        }
        // The destination mount publishes the riding flags and, for another boat, the new seat.
        self.clear_bedrock_boat_seat(rider, revision);
        let links =
            self.bedrock_links_after_removal(rider.get_entity().entity_id, previous_first, ids);
        self.send_passenger_update(world, rider.get_player(), ids, &links, dispatch);
    }

    fn remove_passenger_internal(
        &self,
        passenger_id: i32,
        reason: PassengerRemoval,
        expected_revision: Option<u64>,
    ) -> bool {
        self.remove_passenger_validated(passenger_id, reason, expected_revision, &|| true, || true)
    }

    #[expect(clippy::too_many_lines)]
    fn remove_passenger_validated(
        &self,
        passenger_id: i32,
        reason: PassengerRemoval,
        expected_revision: Option<u64>,
        carrier_current: &dyn Fn() -> bool,
        validate_rider: impl FnOnce() -> bool,
    ) -> bool {
        let previous_attachment = self
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|p| p.get_entity().entity_id == passenger_id)
            .map(|p| {
                (
                    p.clone(),
                    p.get_entity().riding_revision.load(Ordering::Acquire),
                )
            });
        let Some((previous_rider, riding_revision)) = previous_attachment else {
            return false;
        };
        if expected_revision.is_some_and(|expected| expected != riding_revision) {
            return false;
        }
        let previous_entity = previous_rider.get_entity();
        let previous_world = previous_entity.world.load_full();
        let previous_position = previous_entity.pos.load();
        let previous_teleport = previous_rider
            .get_player()
            .map(|player| player.position_teleport_id.load(Ordering::Acquire));
        if !self.allow_dismount(previous_entity, reason) {
            return false;
        }
        let reposition = reason != PassengerRemoval::Teleport;

        let world = self.world.load_full();
        let (removed_passenger, passenger_ids, previous_first) = {
            let _commit = world
                .riding_link_commits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A dismount or exit callback can move the carrier without changing the rider.
            if !carrier_current() {
                return false;
            }
            let mut passengers = self
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous_first = passengers.first().map(|p| p.get_entity().entity_id);
            let detached = passengers
                .iter()
                .position(|p| p.get_entity().entity_id == passenger_id)
                .and_then(|idx| {
                    let passenger = passengers[idx].clone();
                    let rider = passenger.get_entity();
                    let mut vehicle = rider
                        .vehicle
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    // Only the owner of both links may detach and publish the change.
                    let carrier = vehicle
                        .as_ref()
                        .and_then(Weak::upgrade)
                        .filter(|current| std::ptr::eq(current.get_entity(), self))?;
                    if rider.riding_revision.load(Relaxed) != riding_revision
                        && reason != PassengerRemoval::VehicleRemoved
                    {
                        return None;
                    }
                    if !validate_rider() {
                        return None;
                    }
                    self.record_outgoing_ride(
                        passenger.as_ref(),
                        rider.riding_revision(),
                        rider.pos.load(),
                    );
                    passengers.remove(idx);
                    *vehicle = None;
                    // Vanilla prevents immediate re-mounting and clears the rider flag.
                    rider.riding_cooldown.store(60, Relaxed);
                    rider
                        .bedrock_flags
                        .fetch_and(!(1i64 << entity_data_flag::RIDING), Relaxed);
                    let revision = rider
                        .riding_revision
                        .fetch_add(1, Ordering::Release)
                        .wrapping_add(1);
                    rider.riding.store(false, Ordering::Release);
                    let dispatch = world.entity_tracker.begin_unlink(passenger_id);
                    drop(vehicle);
                    Some((passenger, revision, carrier, dispatch))
                });
            let passenger_ids: Vec<VarInt> = passengers
                .iter()
                .map(|p| VarInt(p.get_entity().entity_id))
                .collect();
            (detached, passenger_ids, previous_first)
        };

        if let Some((passenger, riding_revision, carrier, dispatch)) = removed_passenger {
            passenger.on_stopped_riding();
            carrier.on_passenger_removed(passenger.as_ref(), passenger_ids.is_empty());
            let vehicle_box = self.bounding_box.load();
            let exit_position = self.pos.load();
            let passenger_entity = passenger.get_entity();
            let rider_position = passenger_entity.pos.load();
            let vehicle_exit = self.is_boat_or_minecart();
            // Exit listeners can move a rider before the old attachment is unlinked.
            let reposition = reposition
                && passenger_entity.riding_revision() == riding_revision
                && rider_position == previous_position
                && Arc::ptr_eq(&previous_world, &passenger_entity.world.load())
                && previous_teleport.is_none_or(|id| {
                    passenger.get_player().is_some_and(|player| {
                        player.position_teleport_id.load(Ordering::Acquire) == id
                    })
                });

            // Pre-allocate teleport ID and block movement packets BEFORE sending
            // CSetPassengers. This prevents a race condition where the client receives
            // the dismount packet, sends stale position packets from the old riding
            // position, and the server processes them before the teleport arrives.
            let teleport_id = if reposition && let Some(player) = passenger.get_player() {
                // Use fallback position as placeholder — updated below with real position
                let placeholder = Vector3::new(exit_position.x, vehicle_box.max.y, exit_position.z);
                previous_teleport.and_then(|expected| {
                    player.reserve_riding_teleport(placeholder, expected, riding_revision)
                })
            } else {
                None
            };

            let pending = teleport_id.map(|id| PendingTeleport {
                passenger: passenger.clone(),
                revision: riding_revision,
                id: id.into(),
                queued: false,
            });

            if Arc::ptr_eq(&world, &passenger_entity.world.load())
                && passenger_entity
                    .removal_reason
                    .load()
                    .is_none_or(|reason| reason.should_destroy())
            {
                world.emit_game_event_with_context(
                    GameEvent::EntityDismount.name(),
                    exit_position,
                    &crate::world::game_event::GameEventContext::new(
                        Some(passenger.as_ref()),
                        None,
                    ),
                );
            }

            passenger_entity.send_bedrock_riding_flags(passenger.as_ref(), riding_revision);
            self.clear_bedrock_boat_seat(passenger.as_ref(), riding_revision);

            // Send CSetPassengers directly to the dismounting player before broadcasting it.
            let links =
                self.bedrock_links_after_removal(passenger_id, previous_first, &passenger_ids);
            self.send_passenger_update(
                &world,
                passenger.get_player(),
                &passenger_ids,
                &links,
                dispatch,
            );

            let sync_relocation = || {
                if reason != PassengerRemoval::Teleport
                    && passenger_entity.pos.load() != previous_position
                    && let Some(generation) = teleport_id.or_else(|| {
                        let player = passenger.get_player()?;
                        let generation = player.teleport_id_count.load(Ordering::Acquire);
                        (Some(player.position_teleport_id.load(Ordering::Acquire))
                            == previous_teleport)
                            .then_some(generation)
                    })
                {
                    let rider = passenger.clone();
                    let exit_world = previous_world.clone();
                    world.entity_tracker.after_unlink(passenger_id, move || {
                        if let Some(player) = rider.get_player() {
                            let awaiting = player
                                .awaiting_teleport
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            player.sync_detached_exit(&exit_world, generation, riding_revision);
                            drop(awaiting);
                            player.finish_vehicle_exit(
                                &exit_world,
                                generation,
                                riding_revision,
                                previous_position,
                            );
                        }
                    });
                }
            };
            if !reposition || (passenger.get_player().is_some() && teleport_id.is_none()) {
                sync_relocation();
                return false;
            }

            let still_detached = || {
                !passenger_entity.is_removed()
                    && passenger_entity.riding_revision.load(Ordering::Acquire) == riding_revision
                    && Arc::ptr_eq(&world, &passenger_entity.world.load())
                    && teleport_id.is_none_or(|id| {
                        passenger.get_player().is_some_and(|player| {
                            player.teleport_id_count.load(Ordering::Acquire) == id
                        })
                    })
            };
            let still_owns_placement =
                || still_detached() && passenger_entity.pos.load() == rider_position;
            let dismount_pos = if !still_owns_placement() {
                None
            } else if let Some(position) =
                dismount_helper::exceptional_exit(self, passenger.as_ref())
            {
                Some(position)
            } else {
                carrier.vehicle_dismount_position(passenger.as_ref(), &still_owns_placement)
            };

            let dismount_pos = dismount_pos.filter(|_| still_owns_placement());

            // Phase 2: Teleport to safety (unblocks movement)
            if let Some(player) = passenger.get_player() {
                if let Some(pending) = pending {
                    let id = pending.id.0;
                    let Some(dismount_pos) = dismount_pos else {
                        sync_relocation();
                        return false;
                    };
                    if !Self::commit_dismount_position(
                        player,
                        pending.id,
                        riding_revision,
                        rider_position,
                        dismount_pos,
                    ) {
                        sync_relocation();
                        return false;
                    }
                    // The Java vehicle exit keeps the current look and rotates the
                    // preserved delta with the relative rotation.
                    let mut relatives = vec![
                        PositionFlag::DeltaX,
                        PositionFlag::DeltaY,
                        PositionFlag::DeltaZ,
                        PositionFlag::YRot,
                        PositionFlag::XRot,
                    ];
                    if vehicle_exit {
                        relatives.push(PositionFlag::RotateDelta);
                    }
                    let (yaw, pitch) = if player.needs_legacy_rotation() {
                        relatives.retain(|flag| {
                            !matches!(flag, PositionFlag::YRot | PositionFlag::XRot)
                        });
                        player.position_look()
                    } else {
                        (0.0, 0.0)
                    };
                    let packet = CPlayerPosition::new(
                        id.into(),
                        dismount_pos,
                        Vector3::new(0.0, 0.0, 0.0),
                        yaw,
                        pitch,
                        relatives,
                    );
                    let exit = if self.entity_type.boat.is_some() {
                        crate::net::java::RidingPosition::BoatExit
                    } else {
                        crate::net::java::RidingPosition::Exit
                    };
                    let exit_world = world.clone();
                    world.entity_tracker.after_unlink(passenger_id, move || {
                        pending.send(&exit_world, rider_position, &packet, exit);
                    });
                }

                // Vanilla: setSneaking(false) after dismount via sneak input
                if still_detached() && passenger_entity.sneaking.load(Relaxed) {
                    passenger_entity.set_sneaking(false);
                }
            } else if let Some(dismount_pos) = dismount_pos {
                passenger_entity.set_pos(dismount_pos);
            }
            still_detached()
                && dismount_pos.is_some_and(|position| passenger_entity.pos.load() == position)
        } else {
            // No passenger was removed, still need to broadcast the passenger list
            self.send_passenger_update(&world, None, &passenger_ids, &[], None);
            false
        }
    }

    pub fn check_out_of_world(&self, dyn_self: &dyn EntityBase) {
        if self.pos.load().y < f64::from(self.world.load().dimension.min_y) - 64.0 {
            dyn_self.tick_in_void(dyn_self);
        }
    }

    pub fn reset_state(&self) {
        self.pose.store(EntityPose::Standing);
        self.refresh_dimensions();
        // Through the flag too, or both editions keep showing the glide after respawn
        if self.is_fall_flying() {
            self.set_fall_flying(false);
        }
        self.extinguish();
        self.set_on_fire(false);
    }

    pub fn slow_movement(&self, state: &BlockState, multiplier: Vector3<f64>) {
        match self.entity_type.id {
            v if v == EntityType::PLAYER.id => {
                if let Some(player_entity) = self.get_player()
                    && player_entity.is_flying()
                {
                    return;
                }
            }
            v if (v == EntityType::SPIDER.id || v == EntityType::CAVE_SPIDER.id)
                && Block::from_state_id(state.id).id == Block::COBWEB.id =>
            {
                return;
            }
            v if v == EntityType::FROSTBITE.id
                && Block::from_state_id(state.id).id == Block::POWDER_SNOW.id =>
            {
                return;
            }
            v if v == EntityType::WITHER.id => {
                return;
            }
            _ => {}
        }
        self.fall_distance.store(0.0);
        self.movement_multiplier.store(multiplier);
    }

    pub fn set_custom_data(&self, namespace: &str, key: &str, value: NbtTag) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data
            .child_tags
            .insert(namespace.into(), NbtTag::Compound(namespace_data));
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<NbtTag> {
        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        custom_data
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let Some(NbtTag::Compound(mut namespace_data)) = custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data
                .child_tags
                .insert(namespace.into(), NbtTag::Compound(namespace_data));
        }
    }

    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }
}

impl Entity {
    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        let position = self.pos.load();
        nbt.put_string(
            "id",
            format!("minecraft:{}", self.entity_type.resource_name),
        );
        nbt.put_uuid("UUID", self.entity_uuid);
        let (x, z) = self
            .get_vehicle()
            .map_or((position.x, position.z), |vehicle| {
                let vehicle_pos = vehicle.get_entity().pos.load();
                (vehicle_pos.x, vehicle_pos.z)
            });
        nbt.put(
            "Pos",
            NbtTag::List(vec![x.into(), position.y.into(), z.into()]),
        );
        let velocity = self.velocity.load();
        nbt.put(
            "Motion",
            NbtTag::List(vec![
                velocity.x.into(),
                velocity.y.into(),
                velocity.z.into(),
            ]),
        );
        nbt.put(
            "Rotation",
            NbtTag::List(vec![self.yaw.load().into(), self.pitch.load().into()]),
        );
        if self.entity_type != &EntityType::PLAYER {
            nbt.put_short("Air", self.air_supply.load(Relaxed) as i16);
        }
        nbt.put_double("fall_distance", self.fall_distance.load());
        nbt.put_short("Fire", self.fire_ticks.load(Relaxed) as i16);
        nbt.put_bool("OnGround", self.on_ground.load(Relaxed));
        nbt.put_bool("Invulnerable", self.invulnerable.load(Relaxed));
        nbt.put_int("PortalCooldown", self.portal_cooldown.load(Relaxed) as i32);
        if let Some(custom_name) = &**self.custom_name.load() {
            let mut tag = custom_name
                .to_nbt_tag_for_version(&pumpkin_util::version::JavaMinecraftVersion::V_26_4);
            // A literal string starting with '{' would read back as legacy JSON, so keep it a compound.
            if let NbtTag::String(text) = &tag
                && text.starts_with('{')
            {
                let mut literal = NbtCompound::new();
                literal.put_string("text", text.to_string());
                tag = NbtTag::Compound(literal);
            }
            nbt.put("CustomName", tag);
        }
        if self.custom_name_visible.load(Relaxed) {
            nbt.put_bool("CustomNameVisible", true);
        }
        if self.is_silent() {
            nbt.put_bool("Silent", true);
        }
        if self.has_no_gravity() {
            nbt.put_bool("NoGravity", true);
        }
        if self.has_glowing_tag.load(Relaxed) {
            nbt.put_bool("Glowing", true);
        }
        let frozen_ticks = self.frozen_ticks.load(Relaxed);
        if frozen_ticks > 0 {
            nbt.put_int("TicksFrozen", frozen_ticks);
        }
        if self.has_visual_fire.load(Relaxed) {
            nbt.put_bool("HasVisualFire", true);
        }

        let tags = self
            .scoreboard_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !tags.is_empty() {
            nbt.put(
                "Tags",
                NbtTag::List(
                    tags.iter()
                        .map(|tag| NbtTag::String(tag.as_str().into()))
                        .collect(),
                ),
            );
        }

        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !custom_data.is_empty() {
            nbt.put_compound("data", custom_data.clone());
        }
    }

    fn read_placement_nbt(&self, nbt: &NbtCompound) {
        if let Some(position) = nbt.get_list("Pos")
            && position.len() >= 3
        {
            let x = position[0].extract_double().unwrap_or(0.0);
            let y = position[1].extract_double().unwrap_or(0.0);
            let z = position[2].extract_double().unwrap_or(0.0);
            let pos = Vector3::new(
                x.clamp(-MAX_HORIZONTAL_POSITION, MAX_HORIZONTAL_POSITION),
                y.clamp(-MAX_VERTICAL_POSITION, MAX_VERTICAL_POSITION),
                z.clamp(-MAX_HORIZONTAL_POSITION, MAX_HORIZONTAL_POSITION),
            );
            if pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite() {
                self.set_pos(pos);
                self.last_sent_pos.store(self.pos.load());
            }
        }
        if let Some(velocity) = nbt.get_list("Motion")
            && velocity.len() >= 3
        {
            let [x, y, z] = [0, 1, 2].map(|axis| {
                let motion = velocity[axis].extract_double().unwrap_or(0.0);
                if motion.abs() > MAX_LOADED_MOTION {
                    0.0
                } else {
                    motion
                }
            });
            self.velocity.store(Vector3::new(x, y, z));
        }
        if let Some(rotation) = nbt.get_list("Rotation")
            && rotation.len() >= 2
        {
            let yaw = rotation[0].extract_float().unwrap_or(0.0);
            let pitch = rotation[1].extract_float().unwrap_or(0.0);
            if yaw.is_finite() && pitch.is_finite() {
                self.set_rotation(yaw, pitch);
                // TODO: use `pumpkin_util::math::pack_degrees`.
                let yaw_byte = (yaw * 256.0 / 360.0).rem_euclid(256.0) as u8;
                let pitch_byte = (pitch * 256.0 / 360.0).rem_euclid(256.0) as u8;
                self.last_sent_yaw.store(yaw_byte, Relaxed);
                self.last_sent_pitch.store(pitch_byte, Relaxed);
                self.head_yaw.store(yaw);
                self.last_sent_head_yaw.store(yaw_byte, Relaxed);
            }
        }
    }

    pub fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        self.read_nbt_with_max_air_supply(nbt, breath::MAX_AIR);
    }

    fn read_nbt_with_max_air_supply(&self, nbt: &NbtCompound, max_air_supply: i32) {
        self.read_placement_nbt(nbt);
        self.fire_ticks.store(
            i32::from(nbt.get_numeric_short("Fire").unwrap_or(0)),
            Relaxed,
        );
        self.on_ground
            .store(nbt.get_bool("OnGround").unwrap_or(false), Relaxed);
        self.fall_distance.store(
            nbt.get_numeric_double("fall_distance")
                .or_else(|| nbt.get_numeric_double("FallDistance"))
                .unwrap_or(0.0),
        );
        if self.entity_type != &EntityType::PLAYER {
            let air = nbt
                .get_numeric_short("Air")
                .map_or(max_air_supply, i32::from);
            self.air_supply.store(air, Relaxed);
            self.set_synced_data(tracked_data::entity::DATA_AIR_SUPPLY_ID, VarInt(air));
        }
        self.invulnerable
            .store(nbt.get_bool("Invulnerable").unwrap_or(false), Relaxed);
        self.portal_cooldown
            .store(nbt.get_int("PortalCooldown").unwrap_or(0) as u32, Relaxed);
        if let Some(name) = nbt.get("CustomName") {
            // Vanilla stores a text component tag; a string is literal text. Older
            // Pumpkin saves hold a JSON string (same data version, so it can't be told
            // apart by version); the writer never emits a literal starting with '{'.
            let component = match name {
                NbtTag::String(json) if json.starts_with('{') => {
                    pumpkin_util::serde_json::from_str(json)
                        .unwrap_or_else(|_| TextComponent::from_nbt(name))
                }
                _ => TextComponent::from_nbt(name),
            };
            // set_custom_name also updates the synced tracked data
            self.set_custom_name(component);
        } else {
            self.clear_custom_name();
        }
        let custom_name_visible = nbt.get_bool("CustomNameVisible").unwrap_or(false);
        if self.custom_name_visible.load(Relaxed) != custom_name_visible {
            self.set_custom_name_visible(custom_name_visible);
        }
        self.set_silent(nbt.get_bool("Silent").unwrap_or(false));
        self.set_has_no_gravity(nbt.get_bool("NoGravity").unwrap_or(false));
        self.set_glowing(nbt.get_bool("Glowing").unwrap_or(false));
        self.frozen_ticks
            .store(nbt.get_int("TicksFrozen").unwrap_or(0), Relaxed);
        self.has_visual_fire
            .store(nbt.get_bool("HasVisualFire").unwrap_or(false), Relaxed);

        let custom_data = nbt
            .get_compound("data")
            .or_else(|| nbt.get_compound("PumpkinCustomData"))
            .or_else(|| nbt.get_compound("BukkitValues"));
        *self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            custom_data.cloned().unwrap_or_default();

        {
            let mut tags = self
                .scoreboard_tags
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tags.clear();
            if let Some(tag_list) = nbt.get_list("Tags") {
                tags.extend(
                    tag_list
                        .iter()
                        .filter_map(|tag| tag.extract_string().map(str::to_owned))
                        .take(MAX_SCOREBOARD_TAGS),
                );
            }
        }

        if let Some(team_name) = nbt.get_string("Team") {
            self.join_team(team_name);
        }
    }

    pub(crate) fn join_team(&self, team_name: &str) {
        if self.entity_type == &EntityType::PLAYER {
            return;
        }
        let world = self.world.load();
        let scoreboard_name = self.entity_uuid.to_string();
        let mut scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if scoreboard.get_team(team_name).is_none() {
            tracing::warn!(
                "Unable to add entity to team \"{team_name}\" (that team probably doesn't exist)"
            );
            return;
        }
        scoreboard.add_player_to_team(&*world, team_name, scoreboard_name);
    }
}

impl Entity {
    pub(crate) fn base_tick(&self, caller: &dyn EntityBase) {
        // Recomputed during movement/block-collision handling in the same tick.
        let was_in_powder_snow = self.is_in_powder_snow.load(Ordering::Relaxed);
        self.was_in_powder_snow
            .store(was_in_powder_snow, Ordering::Relaxed);
        self.is_in_powder_snow.store(false, Ordering::Relaxed);

        self.tick_portal(caller);
        if self.entity_type.boat.is_some() && caller.vehicle_contact_tick_reach().is_some() {
            // The boat's two block-effect passes apply fluid contact through the shared collector.
            self.update_fluid_interaction(caller);
        } else {
            self.update_fluid_state(caller);
        }
        self.check_out_of_world(caller);
        let fire_ticks = self.fire_ticks.load(Ordering::Relaxed);

        // Check for fire immunity (or if the specific entity is)
        let is_immune = self.is_fire_immune();
        if fire_ticks > 0 {
            if is_immune {
                self.fire_ticks.store(fire_ticks - 4, Ordering::Relaxed);
                if self.fire_ticks.load(Ordering::Relaxed) < 0 {
                    self.extinguish();
                }
            } else {
                // lava deals its own damage.
                if fire_ticks % 20 == 0 && !self.touching_lava.load(Ordering::SeqCst) {
                    caller.damage(caller, 1.0, DamageType::ON_FIRE);
                }

                self.fire_ticks.store(fire_ticks - 1, Ordering::Relaxed);
            }
        }

        // Check if visual fire should be sent
        let should_render_fire = self.fire_ticks.load(Ordering::Relaxed) > 0
            && !is_immune
            && self
                .behavior
                .as_ref()
                .is_none_or(|behavior| behavior.renders_fire());
        self.set_on_fire(should_render_fire);

        let riding_cooldown = self.riding_cooldown.load(Ordering::Relaxed);
        if riding_cooldown > 0 {
            self.riding_cooldown
                .store(riding_cooldown - 1, Ordering::Relaxed);
        }
        self.first_tick.store(false, Ordering::Relaxed);
    }
}

impl EntityBase for Entity {
    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        self.update_last_pos();
        self.base_tick(caller);
    }

    fn get_entity(&self) -> &Entity {
        self
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl<T: EntityBase + ?Sized> NBTStorage for T {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        EntityBase::write_nbt(self, nbt);
    }

    fn read_nbt_non_mut(&self, nbt: &NbtCompound) {
        EntityBase::read_nbt_non_mut(self, nbt);
    }
}

pub trait NBTStorage: Send + Sync {
    fn write_nbt(&self, _nbt: &mut NbtCompound) {}

    fn read_nbt(&mut self, nbt: &mut NbtCompound) {
        self.read_nbt_non_mut(nbt);
    }

    fn read_nbt_non_mut(&self, _nbt: &NbtCompound) {}
}

pub trait NBTStorageInit: Send + Sync + Sized {
    fn create_from_nbt(_nbt: &mut NbtCompound) -> Option<Self> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Represents various entity flags that are sent in entity metadata.
///
/// These flags are used by the client to modify the rendering of entities based on their current state.
///
/// **Purpose:**
///
/// This enum provides a more type-safe and readable way to represent entity flags compared to using raw integer values.
pub enum Flag {
    /// Indicates if the entity is on fire.
    OnFire = 0,
    /// Indicates if the entity is sneaking.
    Sneaking = 1,
    /// Indicates if the entity is sprinting.
    Sprinting = 3,
    /// Indicates if the entity is swimming.
    Swimming = 4,
    /// Indicates if the entity is invisible.
    Invisible = 5,
    /// Indicates if the entity is glowing.
    Glowing = 6,
    /// Indicates if the entity is flying due to a fall.
    FallFlying = 7,
}

impl Flag {
    #[must_use]
    pub const fn to_bedrock(&self) -> Option<u32> {
        match self {
            Self::OnFire => Some(entity_data_flag::ON_FIRE),
            Self::Sneaking => Some(entity_data_flag::SNEAKING),
            Self::Sprinting => Some(entity_data_flag::SPRINTING),
            Self::Swimming => Some(entity_data_flag::SWIMMING),
            Self::Invisible => Some(entity_data_flag::INVISIBLE),
            Self::FallFlying => Some(entity_data_flag::GLIDING),
            Self::Glowing => None,
        }
    }
}

fn interact_with_shears(
    target: &(impl EntityBase + ?Sized),
    player: &Arc<Player>,
    stack: &mut ItemStack,
    hand: pumpkin_util::Hand,
) -> Option<bool> {
    if stack.item != &pumpkin_data::item::Item::SHEARS {
        return None;
    }
    if let Some(sheared) = target
        .get_entity()
        .shear_off_all_leash_connections(target, Some(player))
    {
        if sheared {
            let _ = player.damage_held_stack(stack, 1, hand);
        }
        return Some(sheared);
    }
    let mob = target.get_mob()?;
    if mob.can_shear_equipment(player) && !player.get_entity().is_sneaking() {
        mob.attempt_to_shear_equipment(player, stack, hand)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_rider_position_hook_can_read_the_attachment()
    -> crate::world::vehicle_tests::TestResult {
        use crate::world::vehicle_tests::{CENTER, java_rider, vehicle_world};

        struct ObservedBoat {
            entity: Entity,
            positioned: AtomicBool,
        }

        impl EntityBase for ObservedBoat {
            fn get_entity(&self) -> &Entity {
                &self.entity
            }

            fn get_living_entity(&self) -> Option<&LivingEntity> {
                None
            }

            fn cast_any(&self) -> &dyn std::any::Any {
                self
            }

            fn on_rider_positioned(&self, passenger: &dyn EntityBase) {
                let rider = passenger.get_entity();
                assert!(rider.vehicle.try_lock().is_ok());
                assert!(rider.get_vehicle().is_some());
                assert!(
                    passenger
                        .get_player()
                        .is_some_and(|player| { player.awaiting_teleport.try_lock().is_ok() })
                );
                self.positioned.store(true, Relaxed);
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (player, _stream) = java_rider(&server, &world, "Rider")?;
        let boat = Arc::new(ObservedBoat {
            entity: Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT),
            positioned: AtomicBool::new(false),
        });
        assert!(!boat.positioned.load(Relaxed));
        world.spawn_entity(boat.clone());
        boat.entity.add_passenger(boat.clone(), player);
        assert!(boat.positioned.load(Relaxed));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_exit_uses_the_guarded_start_even_when_already_at_the_target()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use std::time::{Duration, Instant};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let rider = player.get_entity();
        let before = rider.pos.load();
        let exit = before.add_raw(1.0, 0.0, 0.0);
        let revision = rider.riding_revision();
        let id = player.start_teleport(exit);
        rider.set_pos(exit);
        std::thread::scope(|scope| {
            // Once the exit owns the teleport lock it has prepared the position, but
            // it cannot validate the starting point until we release the riding link.
            let link = rider
                .vehicle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            scope.spawn(|| {
                assert!(Entity::commit_dismount_position(
                    &player,
                    id.into(),
                    revision,
                    before,
                    exit
                ));
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while player.awaiting_teleport.try_lock().is_ok() {
                assert!(
                    Instant::now() < deadline,
                    "exit never acquired the reservation"
                );
                std::thread::yield_now();
            }
            rider.set_pos(before);
            drop(link);
        });
        assert_eq!(rider.pos.load(), exit);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn prepared_seat_keeps_chunk_and_block_in_sync_after_an_intervening_move()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let seat = Vector3::new(8.5, 64.0, 8.5);
        let rider = Entity::new(world.clone(), seat.add_raw(0.1, 0.0, 0.0), &EntityType::PIG);
        // No block change at preparation time, but the rider crosses a chunk before the write.
        let apply = rider
            .prepare_position(seat, true)
            .ok_or("missing seat update")?;
        rider.set_pos(seat.add_raw(16.0, 0.0, 0.0));
        apply();
        assert_eq!(rider.pos.load(), seat);
        let block = BlockPos::floored_v(seat);
        assert_eq!(rider.chunk_pos.load(), block.chunk_position());
        assert_eq!(rider.block_pos.load(), block);
        assert_eq!(rider.last_biome_update_pos.load(), block);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn prepared_seat_uses_the_target_biome_instead_of_an_intervening_cache_value()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let seat = Vector3::new(8.5, 64.0, 8.5);
        let rider = Entity::new(world.clone(), seat.add_raw(0.1, 0.0, 0.0), &EntityType::PIG);
        let expected = world.level.get_biome(&BlockPos::floored_v(seat));
        // Model the stale cache read when another move updates the biome during preparation.
        assert!(!std::ptr::eq(expected, &Biome::PLAINS));
        rider.current_biome.store(Arc::new(&Biome::PLAINS));
        let apply = rider
            .prepare_position(seat, true)
            .ok_or("missing seat update")?;
        rider.set_pos(seat.add_raw(16.0, 0.0, 0.0));
        apply();
        assert!(std::ptr::eq(*rider.current_biome.load_full(), expected));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn seat_replaced_during_position_adjustment_keeps_the_new_seat()
    -> Result<(), Box<dyn std::error::Error>> {
        struct ReplaceSeat(std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>);
        impl EntityBehavior for ReplaceSeat {
            fn position(&self, _: &Entity, position: Vector3<f64>) -> Vector3<f64> {
                let action = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(action) = action {
                    action();
                }
                position
            }
        }
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(Entity::new(world.clone(), pos, &EntityType::OAK_BOAT));
        let next = Arc::new(Entity::new(
            world.clone(),
            pos.add_raw(8.0, 0.0, 0.0),
            &EntityType::OAK_BOAT,
        ));
        let hook = Arc::new(ReplaceSeat(std::sync::Mutex::default()));
        let mut rider = Entity::new(world.clone(), pos, &EntityType::PIG);
        rider.behavior = Some(hook.clone());
        let rider = Arc::new(rider);
        boat.add_passenger_silently(boat.clone(), rider.clone());
        let old = boat.clone();
        let passenger = rider.clone();
        let new = next.clone();
        *hook
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(move || {
            old.remove_passenger_on_disconnect(passenger.entity_id);
            new.add_passenger_silently(new.clone(), passenger.clone());
            position_rider(new.as_ref(), passenger.as_ref());
        }));
        position_rider(boat.as_ref(), rider.as_ref());
        assert!(next.has_passenger(rider.entity_id));
        assert_eq!(rider.pos.load().x, next.pos.load().x);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn silent_detach_checks_the_carrier_under_the_commit_lock()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let child = Arc::new(Entity::new(world.clone(), pos, &EntityType::CHICKEN));
        let pig = Arc::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        pig.add_passenger_silently(pig.clone(), child.clone());
        let revision = child.riding_revision();
        assert!(pig.has_passenger(child.entity_id));
        let result =
            pig.detach_passenger_if_current(child.entity_id, None, Some(revision), &|| {
                assert!(world.riding_link_commits.try_lock().is_err());
                false
            });
        assert!(result.is_none());
        assert!(pig.has_passenger(child.entity_id));
        assert_eq!(child.riding_revision(), revision);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn silent_detach_rearms_an_interrupted_riding_flags_flush()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let rider = Arc::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        let boat = Arc::new(Entity::new(world.clone(), pos, &EntityType::OAK_BOAT));
        boat.add_passenger_silently(boat.clone(), rider.clone());
        let revision = rider.riding_revision();
        assert!(rider.has_vehicle());
        // The tracker consumed the retry and sampled the revision just before detach.
        boat.detach_passenger_if_current(rider.entity_id, None, Some(revision), &|| true);
        assert!(!rider.has_vehicle());
        assert_ne!(rider.riding_revision(), revision);
        // Consume the detach update so it cannot mask a missing retry on revision mismatch.
        assert!(rider.bedrock_flags_dirty.swap(false, Ordering::AcqRel));
        rider.send_bedrock_riding_flags(rider.as_ref(), revision);
        assert!(rider.bedrock_flags_dirty.load(Ordering::Acquire));
        rider.flush_bedrock_flags(rider.as_ref());
        assert!(!rider.bedrock_flags_dirty.load(Ordering::Acquire));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_dismount_flags_preserve_a_new_leash() -> crate::world::vehicle_tests::TestResult
    {
        use crate::entity::{mob::Mob, vehicle::boat::BoatEntity};
        use crate::world::vehicle_tests::*;
        use std::cell::Cell;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (front, mut first) = bedrock_rider(&server, &world, "Front").await?;
        let (rear, mut second) = bedrock_rider(&server, &world, "Rear").await?;
        mark_origin_chunk_sent(&front);
        mark_origin_chunk_sent(&rear);
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let leashed = 1i64 << entity_data_flag::LEASHED;
        let riding = 1i64 << entity_data_flag::RIDING;
        let no_ai = 1i64 << entity_data_flag::NO_AI;
        let blocking = 1i64 << (entity_data_flag::BLOCKING - 64);
        for interrupt_retry in [false, true] {
            let pig = mount_pig(&world, &boat);
            pig.mob_entity.set_no_ai(true);
            let rider = pig.get_entity();
            let id = rider.entity_id;
            assert!(boat.get_entity().remove_passenger_before_teleport(id));
            assert!(!rider.has_vehicle());
            let revision = rider.riding_revision();
            rider.flush_bedrock_flags(pig.as_ref());
            assert!(!rider.bedrock_flags_dirty.load(Relaxed));
            while first.try_recv().is_ok() {}
            while second.try_recv().is_ok() {}
            let samples = Cell::new(0);
            rider.send_bedrock_flag_words(&world, revision, || {
                let words = rider.bedrock_flag_words(pig.mob_metadata());
                samples.set(samples.get() + 1);
                // Each pass samples once, validates two viewers, then checks delivery.
                // Interrupt the last validation after sampling, before the vehicle lock.
                match samples.get() {
                    3 => {
                        assert!(rider.leash_to(front.clone()));
                        // Isolate the retry from the leash publisher's own repair.
                        rider.bedrock_flags_dirty.store(false, Relaxed);
                    }
                    7 if interrupt_retry => {
                        rider.bedrock_flags_two.fetch_or(blocking, Relaxed);
                    }
                    _ => {}
                }
                words
            });
            assert!(rider.is_leashed());
            assert_eq!(rider.riding_revision(), revision);
            let mut sequences = [&mut first, &mut second].map(|queue| {
                let flags = queued_flag_words(queue, id);
                assert_eq!(
                    flags.last().map(|(primary, secondary)| (
                        primary & (leashed | riding | no_ai),
                        secondary.map(|f| f & blocking)
                    )),
                    Some((leashed | no_ai, Some(0)))
                );
                flags
                    .into_iter()
                    .map(|(primary, _)| primary & leashed != 0)
                    .collect::<Vec<_>>()
            });
            sequences.sort();
            assert_eq!(
                sequences,
                [vec![false, true, true], vec![true, false, true]]
            );
            assert_eq!(samples.get(), 8);
            assert_eq!(rider.bedrock_flags_dirty.load(Relaxed), interrupt_retry);
            world.entity_tracker.update_all(&world);
            for queue in [&mut first, &mut second] {
                let flags = queued_flag_words(queue, id);
                if interrupt_retry {
                    let [(primary, Some(secondary))] = flags.as_slice() else {
                        return Err("expected one complete flag repair".into());
                    };
                    assert_eq!(primary & (leashed | riding | no_ai), leashed | no_ai);
                    assert_eq!(secondary & blocking, blocking);
                } else {
                    assert!(flags.is_empty());
                }
            }
            world.entity_tracker.update_all(&world);
            assert!(queued_riding_flags(&mut first, id).is_empty());
            assert!(queued_riding_flags(&mut second, id).is_empty());
        }
        shutdown_vehicle_world(&world).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leash_churn_defers_the_latest_holder() -> crate::world::vehicle_tests::TestResult {
        use crate::entity::passive::pig::PigEntity;
        use crate::world::vehicle_tests::*;
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        use pumpkin_protocol::{
            Packet,
            bedrock::client::CSetActorData,
            java::{
                client::play::{CKeepAlive, CSetEntityLink},
                packet_decoder::TCPNetworkDecoder,
            },
            packet::MultiVersionJavaPacket,
            ser::NetworkReadExt,
        };
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (java, peer) = java_rider(&server, &world, "Front")?;
        let (bedrock, mut packets) = bedrock_rider(&server, &world, "Rear").await?;
        watch_vehicle_chunk(&java)?;
        watch_vehicle_chunk(&bedrock)?;
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        assert!(world.spawn_entity(pig.clone()));
        let entity = pig.get_entity();
        let id = entity.entity_id;
        let latest = bedrock.get_entity().entity_id;
        let mut count = 0;
        entity.publish_leash_with(-1, |_, _| {
            count += 1;
            match count {
                1 => assert!(entity.leash_to(java.clone())),
                2 => assert!(entity.leash_to(bedrock.clone())),
                _ => {}
            }
        });
        assert_eq!(count, 2);
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        for phase in 0..3 {
            if phase > 0 {
                entity.flush_bedrock_flags(pig.as_ref());
            }
            let mut links = Vec::new();
            while let Ok(packet) = packets.try_recv() {
                if let Some((kind, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                    && i32::from(kind) == CSetActorData::PACKET_ID
                    && let Some(holder) = flag_word_of(&payload, id, entity_data_key::LEASH_HOLDER)
                {
                    let flags = flag_word_of(&payload, id, entity_data_key::FLAGS).unwrap();
                    links.push((holder, flags & (1i64 << entity_data_flag::LEASHED) != 0));
                }
            }
            let client = java.client.java().ok_or("missing client")?;
            assert!(client.try_send_packet(&CKeepAlive::new(phase)));
            let java_links = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut links = Vec::new();
                loop {
                    let packet = decoder.get_raw_packet().await?;
                    if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                        return Ok::<_, Box<dyn std::error::Error>>(links);
                    }
                    if packet.id == CSetEntityLink::to_id(CURRENT_MC_VERSION) {
                        let mut data = packet.payload.as_ref();
                        if data.get_i32_be()? == id {
                            links.push(data.get_i32_be()?);
                        }
                    }
                }
            })
            .await??;
            if phase == 1 {
                assert_eq!(links, [(i64::from(latest), true)]);
                assert_eq!(java_links, [latest]);
            } else {
                assert!(links.is_empty() && java_links.is_empty());
            }
        }
        shutdown_vehicle_world(&world).await;
        Ok(())
    }

    #[tokio::test]
    async fn leash_unlink_republishes_riding_flags_after_boarding_during_send()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::passive::pig::PigEntity;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(Entity::new(world.clone(), pos, &EntityType::OAK_BOAT));
        let pig = PigEntity::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        let mut sent = Vec::new();
        pig.get_entity().publish_leash_with(-1, |holder, flags| {
            assert_eq!(holder, -1);
            if sent.is_empty() {
                assert!(boat.add_passenger_forced(boat.clone(), pig.clone()));
            }
            sent.push(flags & (1i64 << entity_data_flag::RIDING) != 0);
        });
        assert_eq!(sent, [false, true]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn delayed_leash_publication_cannot_releash_a_boarded_mob()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::passive::pig::PigEntity;
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(Entity::new(world.clone(), pos, &EntityType::OAK_BOAT));
        let holder: Arc<dyn EntityBase> =
            Arc::new(Entity::new(world.clone(), pos, &EntityType::COW));
        let pig = PigEntity::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        let rider = pig.get_entity();
        // Suspend attach_leash between committing the holder and publishing it.
        {
            let mut leash = rider
                .leashed_to
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            rider.replace_leash_holder(&mut leash, Some(&holder))
        };
        assert!(boat.add_passenger_forced(boat.clone(), pig.clone()));
        rider.send_leash_attached(&holder);
        assert!(boat.has_passenger(rider.entity_id));
        assert!(!rider.has_leash_data());
        let flags = rider.bedrock_flags.load(Relaxed);
        assert_ne!(flags & (1i64 << entity_data_flag::RIDING), 0);
        assert_eq!(flags & (1i64 << entity_data_flag::LEASHED), 0);
        assert_eq!(
            world
                .entities
                .load()
                .iter()
                .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
                .count(),
            1
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn rider_attachment_hook_cannot_commit_a_stale_seat()
    -> crate::world::vehicle_tests::TestResult {
        use crate::world::vehicle_tests::CENTER;
        use std::sync::Mutex;

        struct Rider {
            entity: Entity,
            on_offset: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        }

        impl EntityBase for Rider {
            fn get_entity(&self) -> &Entity {
                &self.entity
            }
            fn get_living_entity(&self) -> Option<&LivingEntity> {
                None
            }
            fn cast_any(&self) -> &dyn std::any::Any {
                self
            }

            fn vehicle_attachment_point(&self, _: &dyn EntityBase) -> Option<Vector3<f64>> {
                let callback = self
                    .on_offset
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(callback) = callback {
                    callback();
                }
                Some(Vector3::default())
            }
        }

        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let boat = Arc::new(Entity::new(world.clone(), CENTER, &EntityType::OAK_BOAT));
        let other = Arc::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let destination = CENTER.add_raw(4.0, 0.0, 0.0);
        let rider = Arc::new(Rider {
            entity: Entity::new(world.clone(), destination, &EntityType::PIG),
            on_offset: Mutex::default(),
        });
        boat.add_passenger_silently(boat.clone(), rider.clone());
        let check = |action: Box<dyn FnOnce() + Send>| {
            *rider
                .on_offset
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(action);
            position_rider(boat.as_ref(), rider.as_ref());
            assert_eq!(rider.entity.pos.load(), destination);
            assert!(
                rider
                    .on_offset
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_none()
            );
        };
        // Same carrier, seat and count, but a new attachment.
        let remount = |carrier: Arc<Entity>| {
            let previous = boat.clone();
            let passenger = rider.clone();
            Box::new(move || {
                previous.remove_passenger_on_disconnect(passenger.entity.entity_id);
                carrier.add_passenger_silently(carrier.clone(), passenger);
            })
        };
        check(remount(boat.clone()));
        let hull = boat.clone();
        let second = other.clone();
        check(Box::new(move || {
            hull.add_passenger_silently(hull.clone(), second);
        }));
        // Move the first rider behind the other, then reorder without changing
        // the tested rider's revision or the passenger count.
        boat.remove_passenger_on_disconnect(rider.entity.entity_id);
        boat.add_passenger_silently(boat.clone(), rider.clone());
        let hull = boat.clone();
        check(Box::new(move || {
            hull.remove_passenger_on_disconnect(other.entity_id);
            hull.add_passenger_silently(hull.clone(), other);
        }));
        let replacement = Arc::new(Entity::new(
            world.clone(),
            destination,
            &EntityType::OAK_BOAT,
        ));
        check(remount(replacement.clone()));
        assert!(replacement.has_passenger(rider.entity.entity_id));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn restored_passengers_keep_bedrock_default_flags()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let position = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(Entity::new(world.clone(), position, &EntityType::OAK_BOAT));
        let rider = Arc::new(Entity::new(world.clone(), position, &EntityType::PIG));
        assert_eq!(rider.bedrock_flags.load(Relaxed), 0);

        boat.add_passenger_silently(boat.clone(), rider.clone());

        let expected = (1i64 << entity_data_flag::RIDING)
            | (1i64 << entity_data_flag::HAS_GRAVITY)
            | (1i64 << entity_data_flag::CLIMB)
            | (1i64 << entity_data_flag::HAS_COLLISION)
            | (1i64 << entity_data_flag::BREATHING);
        assert_eq!(rider.bedrock_flag_word() & expected, expected);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn committed_mount_pose_is_refreshed_after_disconnect()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let position = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(Entity::new(world.clone(), position, &EntityType::OAK_BOAT));
        let rider = Arc::new(Entity::new(world.clone(), position, &EntityType::PLAYER));
        rider.set_pose(EntityPose::Crouching);
        let bounds = || {
            let bbox = rider.bounding_box.load();
            (bbox.min, bbox.max)
        };
        let crouching_box = bounds();

        // Model a disconnect after the mount commits its pose and riding links
        // but before it refreshes metadata and publishes the passenger update.
        boat.add_passenger_silently(boat.clone(), rider.clone());
        let revision = rider.riding_revision();
        rider.pose.store(EntityPose::Standing);
        boat.remove_passenger_on_disconnect(rider.entity_id);
        assert!(!rider.has_vehicle());
        assert_ne!(revision, rider.riding_revision());
        assert_eq!(bounds(), crouching_box);

        boat.finish_passenger_mount(
            boat.as_ref(),
            rider.as_ref(),
            &world,
            CommittedPassengerMount {
                revision,
                first_passenger: true,
                stood: true,
                displaced_driver: None,
                java_placement_baseline: None,
            },
            PassengerMount::Gameplay,
        );
        let standing = rider.get_dimensions(EntityPose::Standing);
        let standing_box = Entity::make_bounding_box(&EntityType::PLAYER, position, &standing);
        assert_ne!(bounds(), crouching_box);
        assert_eq!(bounds(), (standing_box.min, standing_box.max));
        assert!(!rider.set_synced_data(
            tracked_data::entity::DATA_POSE,
            VarInt(EntityPose::Standing as i32),
        ));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vehicle_projection_clips_against_pushable_entities_outside_its_mount_tree()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            ai::test_support::world, passive::pig::PigEntity, vehicle::boat::AbstractBoat,
        };

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let chunk = Vector2::new(0, 0);
        world
            .level
            .loaded_chunks
            .insert(chunk, pumpkin_world::chunk::ChunkData::empty_sync(0, 0));
        Arc::make_mut(
            &mut world
                .active_chunks
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .insert(chunk);
        let start = Vector3::new(6.5, 64.0, 8.5);
        let boat = Arc::new(AbstractBoat::new(Entity::new(
            world.clone(),
            start,
            &EntityType::OAK_BOAT,
        )));
        let pig = PigEntity::new(Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 8.5),
            &EntityType::PIG,
        ));
        world.add_entity_silent(boat.clone());
        world.add_entity_silent(pig.clone());
        assert!(pig.is_pushable());
        assert!(!pig.is_collidable(None));

        let carrier = boat.get_entity();
        let movement = Vector3::new(2.0, 0.0, 0.0);
        let contact_x =
            pig.get_entity().bounding_box.load().min.x - carrier.bounding_box.load().max.x;
        let projected = carrier.project_movement(movement, boat.as_ref());
        assert!((projected.movement.x - contact_x).abs() < 1.0E-7);
        assert!(projected.horizontal);
        assert_eq!(projected.supporting, None);
        assert_eq!(carrier.pos.load(), start);
        assert!(!carrier.horizontal_collision.load(Relaxed));

        boat.move_entity(boat.as_ref(), movement);
        assert!((carrier.pos.load().x - start.x - contact_x).abs() < 1.0E-7);
        assert!(carrier.horizontal_collision.load(Relaxed));

        carrier.set_pos(start);
        carrier.add_passenger(boat.clone(), pig);
        let projected = carrier.project_movement(movement, boat.as_ref());
        assert_eq!(projected.movement, movement);
        assert!(!projected.horizontal);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn riding_cooldown_blocks_normal_but_not_forced_mounts()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let carrier = Arc::new(Entity::new(world.clone(), pos, &EntityType::CAMEL));
        let rider = Arc::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        rider.riding_cooldown.store(1, Relaxed);
        assert!(!carrier.add_passenger(carrier.clone(), rider.clone()));
        assert!(!rider.has_vehicle() && !carrier.has_passengers());
        assert!(carrier.add_passenger_forced(carrier.clone(), rider.clone()));
        assert!(carrier.has_passenger(rider.entity_id));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn forced_mount_rejects_carriers_that_cannot_accept_passengers()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let rider = Arc::new(Entity::new(world.clone(), pos, &EntityType::PIG));
        for kind in [
            &EntityType::MARKER,
            &EntityType::OMINOUS_ITEM_SPAWNER,
            &EntityType::LIGHTNING_BOLT,
        ] {
            let carrier = crate::entity::r#type::from_type(kind, pos, &world, uuid::Uuid::new_v4());
            assert!(
                !carrier
                    .get_entity()
                    .add_passenger_forced(carrier.clone(), rider.clone()),
                "{}",
                kind.resource_name
            );
            assert!(!rider.has_vehicle() && !carrier.get_entity().has_passengers());
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn riding_reservations_require_the_current_attachment_even_with_the_same_teleport_id()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, vehicle::boat::BoatEntity};
        use pumpkin_data::dimension::Dimension;
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let rider = player.get_entity();
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let hull = boat.get_entity();
        let id = player.teleport_id_count.load(Ordering::Acquire);
        // Pause both operations after changing the link but before reserving a position.
        hull.add_passenger_silently(boat.clone(), player.clone());
        let old_seat = rider.riding_revision();
        assert!(hull.remove_passenger_before_teleport(rider.entity_id));
        let old_exit = rider.riding_revision();
        hull.add_passenger_silently(boat.clone(), player.clone());
        let current = rider.riding_revision();
        assert_ne!(old_seat, old_exit);
        assert_ne!(old_exit, current);
        assert_eq!(player.teleport_id_count.load(Ordering::Acquire), id);
        for stale in [old_exit, old_seat] {
            assert_eq!(player.reserve_riding_teleport(pos, id, stale), None);
        }
        let seat = pos.add_raw(0.0, 0.5, 0.0);
        let reserved = player
            .reserve_riding_teleport(seat, id, current)
            .ok_or("lost seat")?;
        // A superseded exit must not use the current reservation to overwrite the seat.
        let before = rider.pos.load();
        assert!(!Entity::commit_dismount_position(
            &player,
            reserved.into(),
            old_exit,
            before,
            pos.add_raw(2.0, 0.0, 0.0)
        ));
        assert_eq!(rider.pos.load(), before);
        assert_eq!(
            *player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some((reserved.into(), seat))
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn riding_reservations_yield_to_a_newer_teleport_on_mount_and_exit()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, vehicle::boat::BoatEntity};
        use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
        use pumpkin_protocol::{
            MultiVersionJavaPacket,
            java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder},
        };

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let rider = player.get_entity();
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        // Try to start a teleport at the last ownership check before the seat write.
        boat.get_entity()
            .add_passenger_silently(boat.clone(), player.clone());
        let target = pos.add_raw(8.0, 0.0, 0.0);
        Entity::place_java_rider(
            boat.as_ref(),
            player.as_ref(),
            &player,
            rider.pos.load(),
            player.teleport_id_count.load(Ordering::Acquire),
            &|| {
                if let Ok(mut pending) = player.awaiting_teleport.try_lock() {
                    *pending = Some((player.next_teleport_id().into(), target));
                    rider.set_pos(target);
                }
                false
            },
        );

        assert_ne!(
            player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .map(|(_, pos)| pos),
            Some(target)
        );
        boat.get_entity().remove_passenger_sync(rider.entity_id);
        let mut results = Vec::new();
        for boarding in [true, false] {
            let before = rider.pos.load();
            let target = before.add_raw(8.0, 2.0, 0.0);
            let latest = std::thread::scope(|scope| {
                // Hold the reservation until the attachment changes, then commit a newer ID.
                let mut pending = player
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                scope.spawn(|| {
                    if boarding {
                        Entity::start_riding(player.clone(), boat.clone(), true);
                    } else {
                        boat.get_entity().remove_passenger(rider.entity_id);
                    }
                });
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while rider.has_vehicle() != boarding {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "ride did not reach reservation"
                    );
                    std::thread::yield_now();
                }
                let id = player.next_teleport_id();
                rider.set_pos(target);
                *pending = Some((id.into(), target));
                id
            });
            results.push(
                rider.pos.load() == target
                    && player.teleport_id_count.load(Ordering::Acquire) == latest
                    && *player
                        .awaiting_teleport
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        == Some((latest.into(), target)),
            );
        }
        assert_eq!(results, [true, true]);
        let client = player.client.java().ok_or("Missing Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73)
                .await?;
        assert!(
            !packets
                .iter()
                .any(|packet| packet.id == CPlayerPosition::to_id(CURRENT_MC_VERSION))
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_dismount_cannot_overwrite_a_newer_same_world_teleport()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
        use pumpkin_protocol::{
            MultiVersionJavaPacket, ServerPacket,
            java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder},
        };

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let rider = player.get_entity();
        let before = rider.pos.load();
        let revision = rider.riding_revision();
        let exit = before.add_raw(1.0, 0.0, 0.0);
        let destination = before.add_raw(8.0, 2.0, 0.0);
        let stale = player.start_teleport(exit);

        // A same-world teleport wins after exit selection but before the placement commit.
        player.request_teleport(destination, 0.0, 0.0);
        let latest = player.teleport_id_count.load(Ordering::Acquire);
        assert_eq!(player.reserve_riding_teleport(exit, stale, revision), None);
        assert_eq!(player.teleport_id_count.load(Ordering::Acquire), latest);
        assert_ne!(latest, stale);
        assert_eq!(rider.pos.load(), destination);
        assert!(!Entity::commit_dismount_position(
            &player,
            stale.into(),
            revision,
            before,
            exit,
        ));
        assert_eq!(rider.pos.load(), destination);
        assert_eq!(
            *player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Some((latest.into(), destination))
        );

        let client = player.client.java().ok_or("Missing Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73)
                .await?;
        let mut positions = packets
            .iter()
            .filter(|packet| packet.id == CPlayerPosition::to_id(CURRENT_MC_VERSION));
        let packet = positions.next().ok_or("Missing replacement teleport")?;
        let sent = CPlayerPosition::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_eq!(sent.teleport_id.0, latest);
        assert_eq!(sent.position, destination);
        assert!(positions.next().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn rotation_segment_rounds_before_wrapping_negative_yaw() {
        assert_eq!(Entity::rotation_segment(-11.250_01), 15);
        assert_eq!(Entity::rotation_segment(-11.25), 0);
        assert_eq!(Entity::rotation_segment(11.249_999), 0);
        assert_eq!(Entity::rotation_segment(11.25), 1);
    }

    #[test]
    fn chunk_coordinates_fit_in_one_atomic_word() {
        assert_eq!(size_of::<EntityChunkPos>(), size_of::<u64>());
        #[cfg(target_has_atomic = "64")]
        assert!(AtomicCell::<AlignedChunkPos>::is_lock_free());

        let pos = EntityChunkPos::new(Vector2::new(i32::MIN, i32::MAX));
        assert_eq!(pos.load(), Vector2::new(i32::MIN, i32::MAX));
        pos.store(Vector2::new(-1, 0));
        assert_eq!(pos.load(), Vector2::new(-1, 0));
    }

    #[tokio::test]
    async fn concurrent_leash_shearing_drops_one_lead_per_connection()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, passive::snow_golem::SnowGolemEntity};
        use std::sync::{Barrier, atomic::AtomicUsize};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let golem = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        let holder: Arc<dyn EntityBase> = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.5, 64.0, 0.5),
            &EntityType::SNOW_GOLEM,
        ));
        let removals = AtomicUsize::new(0);
        for _ in 0..16 {
            golem.get_entity().attach_leash(&holder);
            let barrier = Barrier::new(8);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        barrier.wait();
                        if golem.get_entity().drop_leash_from_shearing(None, None) {
                            removals.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
        }
        assert_eq!(removals.load(Ordering::Relaxed), 16);
        let leads: usize = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<item::ItemEntity>())
            .map(|item| {
                let stack = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if stack.item == &pumpkin_data::item::Item::LEAD {
                    usize::from(stack.item_count)
                } else {
                    0
                }
            })
            .sum();
        assert_eq!(leads, 16);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn equipment_break_status_maps_all_slots() {
        // Status bytes from vanilla EntityEvent: mainhand=47, offhand=48,
        // head=49, chest=50, legs=51, feet=52, body=65, saddle=68.
        let cases: &[(&EquipmentSlot, u8)] = &[
            (&EquipmentSlot::MAIN_HAND, EntityStatus::MainhandBreak as u8),
            (&EquipmentSlot::OFF_HAND, EntityStatus::OffhandBreak as u8),
            (&EquipmentSlot::HEAD, EntityStatus::HeadBreak as u8),
            (&EquipmentSlot::CHEST, EntityStatus::ChestBreak as u8),
            (&EquipmentSlot::LEGS, EntityStatus::LegsBreak as u8),
            (&EquipmentSlot::FEET, EntityStatus::FeetBreak as u8),
            (&EquipmentSlot::BODY, EntityStatus::BodyBreak as u8),
            (&EquipmentSlot::SADDLE, EntityStatus::SaddleBreak as u8),
        ];
        for (i, (slot, expected)) in cases.iter().enumerate() {
            assert_eq!(
                equipment_break_status(slot) as u8,
                *expected,
                "status mismatch at index {i}"
            );
        }
    }

    #[test]
    fn entity_type_bedrock_identifier_mappings() {
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::EXPERIENCE_ORB),
            "minecraft:xp_orb"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::FISHING_BOBBER),
            "minecraft:fishing_hook"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::EVOKER_FANGS),
            "minecraft:evocation_fang"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::TRIDENT),
            "minecraft:thrown_trident"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::FIREWORK_ROCKET),
            "minecraft:fireworks_rocket"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::EYE_OF_ENDER),
            "minecraft:eye_of_ender_signal"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::ZOMBIE_VILLAGER),
            "minecraft:zombie_villager_v2"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::OAK_BOAT),
            "minecraft:boat"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::BAMBOO_RAFT),
            "minecraft:boat"
        );
        assert_eq!(
            entity_type_to_bedrock_identifier(&EntityType::OAK_CHEST_BOAT),
            "minecraft:chest_boat"
        );
        assert_eq!(entity_type_to_bedrock_identifier(&EntityType::COW), "cow");
    }

    #[tokio::test]
    async fn drop_leash_drops_when_the_holder_is_gone() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let cow = Entity::new(world.clone(), pos, &EntityType::COW);
        let knot: Arc<dyn EntityBase> = Arc::new(LeashKnotEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::LEASH_KNOT,
        )));
        cow.attach_leash(&knot);
        drop(knot);
        assert!(cow.drop_leash());
        assert!(!cow.has_leash_data());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn save_keeps_expired_leash_holder_until_the_leashee_ticks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{
            ai::test_support::world, mob::ghast::GhastEntity, passive::cow::CowEntity,
        };
        use pumpkin_data::item::Item;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let pos = Vector3::new(0.5, 64.0, 0.5);
        let cow = CowEntity::new(Entity::new(world.clone(), pos, &EntityType::COW));
        let holder: Arc<dyn EntityBase> = GhastEntity::new(Entity::new(
            world.clone(),
            pos.add_raw(4.0, 0.0, 0.0),
            &EntityType::GHAST,
        ));
        let holder_uuid = holder.get_entity().entity_uuid;
        assert!(world.spawn_entity(holder.clone()));
        assert!(cow.get_entity().attach_leash(&holder));
        let save = |cow: &CowEntity| {
            let mut nbt = NbtCompound::new();
            EntityBase::write_nbt(cow, &mut nbt);
            nbt
        };
        let saved_holder = |nbt: &NbtCompound| nbt.get_compound("leash")?.get_uuid("UUID");
        let leads = || {
            world
                .entities
                .load()
                .iter()
                .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
                .map(|item| {
                    let stack = item
                        .get_item_stack()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if stack.item == &Item::LEAD {
                        usize::from(stack.item_count)
                    } else {
                        0
                    }
                })
                .sum::<usize>()
        };
        assert_eq!(saved_holder(&save(&cow)), Some(holder_uuid));

        world.remove_entity(holder.as_ref());
        drop(holder);
        assert!(world.get_entity_by_uuid(holder_uuid).is_none());
        assert!(cow.get_entity().get_leash_holder().is_none());
        let saved = save(&cow);
        assert_eq!(saved_holder(&saved), Some(holder_uuid));
        assert_eq!(leads(), 0);

        cow.get_entity().tick_leash(cow.as_ref());
        assert!(!save(&cow).has("leash"));
        assert_eq!(leads(), 1);

        let reloaded = CowEntity::new(Entity::new(world.clone(), pos, &EntityType::COW));
        EntityBase::read_nbt_non_mut(reloaded.as_ref(), &saved);
        let reloaded_entity = reloaded.get_entity();
        reloaded_entity
            .tick_count
            .store(LEASH_RESTORE_TIMEOUT, Relaxed);
        reloaded_entity.tick_leash(reloaded.as_ref());
        assert_eq!(saved_holder(&save(&reloaded)), Some(holder_uuid));
        assert_eq!(leads(), 1);

        reloaded_entity.tick_count.fetch_add(1, Relaxed);
        reloaded_entity.tick_leash(reloaded.as_ref());
        assert!(!save(&reloaded).has("leash"));
        assert_eq!(leads(), 2);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn unleash_held_by_keeps_a_leash_moved_to_another_holder()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let knot = |world: &Arc<crate::world::World>| -> Arc<dyn EntityBase> {
            Arc::new(LeashKnotEntity::new(Entity::new(
                world.clone(),
                pos,
                &EntityType::LEASH_KNOT,
            )))
        };
        let old_knot = knot(&world);
        let new_holder = knot(&world);
        let cow = Entity::new(world.clone(), pos, &EntityType::COW);
        cow.attach_leash(&old_knot);
        cow.attach_leash(&new_holder);
        assert!(!cow.unleash_held_by(Some(old_knot.get_entity().entity_id)));
        assert_eq!(
            cow.get_leash_holder()
                .map(|holder| holder.get_entity().entity_id),
            Some(new_holder.get_entity().entity_id)
        );
        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod dimension_tests {
    use pumpkin_data::entity::{EntityPose, EntityType};
    use pumpkin_util::math::vector3::Vector3;

    use super::{Entity, EntityBase};
    use crate::entity::ai::test_support::world;
    use crate::entity::decoration::armor_stand::ArmorStandEntity;
    use crate::entity::interaction::InteractionEntity;
    use crate::entity::mob::warden::WardenEntity;
    use crate::entity::passive::sniffer::{SnifferEntity, SnifferState};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[tokio::test]
    async fn horizontal_piston_push_preserves_player_driven_boat_support() -> TestResult {
        use crate::entity::{MoverType, ai::test_support, r#type::from_type};
        use pumpkin_util::math::position::BlockPos;
        use std::sync::atomic::Ordering::Relaxed;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Driver")?;
        let pos = Vector3::new(8.5, 64.0, 8.5);
        let boat = from_type(&EntityType::OAK_BOAT, pos, &world, uuid::Uuid::new_v4());
        let entity = boat.get_entity();
        entity.add_passenger_silently(boat.clone(), player);
        let support = BlockPos::new(8, 63, 8);
        entity.on_ground.store(true, Relaxed);
        entity.supporting_block_pos.store(Some(support));

        boat.move_by(
            boat.as_ref(),
            MoverType::Piston,
            Vector3::new(0.5, 0.0, 0.0),
        );
        assert!(close(entity.pos.load().x, 9.0));
        assert!(entity.on_ground.load(Relaxed));
        assert_eq!(entity.supporting_block_pos.load(), Some(support));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn horizontal_shell_displacement_preserves_client_ground_state() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let shulker = crate::entity::mob::shulker::ShulkerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::SHULKER,
        ));
        world.spawn_entity(shulker.clone());
        let player = Entity::new(
            world.clone(),
            Vector3::new(0.5, 65.0, 0.5),
            &EntityType::PLAYER,
        );
        player
            .on_ground
            .store(true, std::sync::atomic::Ordering::Relaxed);
        player.move_by_shulker(&player, Vector3::new(0.1, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        assert!(player.supporting_block_pos.load().is_none());
        player.move_by_shulker(&player, Vector3::new(1.0, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        player.set_pos(Vector3::new(0.5, 64.5, 1.2));
        player.move_by_shulker(&player, Vector3::new(0.1, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        shulker
            .get_living_entity()
            .ok_or("missing living entity")?
            .set_health(0.0);
        player.set_pos(Vector3::new(0.5, 65.0, 0.5));
        player.move_by_shulker(&player, Vector3::new(0.1, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        player
            .on_ground
            .store(false, std::sync::atomic::Ordering::Relaxed);
        player.move_by_shulker(&player, Vector3::new(0.1, 0.0, 0.0));
        assert!(!player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vertical_shell_displacement_lands_on_entities_without_a_supporting_block() -> TestResult
    {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let shulker = crate::entity::mob::shulker::ShulkerEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::SHULKER,
        ));
        world.spawn_entity(shulker);
        let player = Entity::new(
            world.clone(),
            Vector3::new(0.5, 65.25, 0.5),
            &EntityType::PLAYER,
        );
        player.move_by_shulker(&player, Vector3::new(0.0, -0.5, 0.0));
        assert_eq!(player.pos.load().y, 65.0);
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        assert!(player.supporting_block_pos.load().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn vertical_shell_displacement_updates_player_support() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &pumpkin_util::math::position::BlockPos::new(0, 63, 0),
            pumpkin_data::Block::STONE.default_state.id,
            crate::world::BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
                | crate::world::BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        let player = Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PLAYER,
        );
        player
            .on_ground
            .store(true, std::sync::atomic::Ordering::Relaxed);
        player.move_by_shulker(&player, Vector3::new(0.1, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        player.move_by_shulker(&player, Vector3::new(0.0, 0.25, 0.0));
        assert!(!player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        assert!(player.supporting_block_pos.load().is_none());
        player.move_by_shulker(&player, Vector3::new(0.0, -0.5, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(
            player.supporting_block_pos.load(),
            Some(pumpkin_util::math::position::BlockPos::new(0, 63, 0))
        );
        player.move_by_shulker(&player, Vector3::new(1.0, 0.0, 0.0));
        assert!(player.on_ground.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(
            player.supporting_block_pos.load(),
            Some(pumpkin_util::math::position::BlockPos::new(0, 63, 0))
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn special_sizes_match_vanilla() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let at =
            |entity_type| Entity::new(world.clone(), Vector3::new(0.0, 64.0, 0.0), entity_type);

        // Interaction keeps its own size when moved
        let interaction = InteractionEntity::new(at(&EntityType::INTERACTION));
        interaction.set_width(2.0);
        interaction.set_height(3.0);
        interaction.entity.set_pos(Vector3::new(10.0, 70.0, 0.0));
        let aabb = interaction.entity.bounding_box.load();
        assert!(close(aabb.min.x, 9.0) && close(aabb.max.y, 73.0));

        // Small stand 0.25 x 0.9875, marker 0 x 0
        let stand = ArmorStandEntity::new(at(&EntityType::ARMOR_STAND));
        stand.set_small(true);
        let size = stand.get_entity().entity_dimension.load();
        assert!(close(f64::from(size.width), 0.25) && close(f64::from(size.height), 0.9875));
        stand.set_marker(true);
        let aabb = stand.get_entity().bounding_box.load();
        assert!(close(aabb.max.y, aabb.min.y) && close(aabb.max.x, aabb.min.x));

        // Warden 1 high while emerging, 2.9 again after
        let warden = WardenEntity::new(at(&EntityType::WARDEN));
        let entity = &warden.mob_entity.living_entity.entity;
        entity.set_pose(EntityPose::Emerging);
        assert!(close(f64::from(entity.entity_dimension.load().height), 1.0));
        entity.set_pose(EntityPose::Standing);
        assert!(close(f64::from(entity.entity_dimension.load().height), 2.9));

        // Sniffer 1.35 high while digging
        let sniffer = SnifferEntity::new(at(&EntityType::SNIFFER));
        sniffer.set_state(SnifferState::Digging);
        let entity = &sniffer.mob_entity.living_entity.entity;
        assert!(close(
            f64::from(entity.entity_dimension.load().height),
            1.35
        ));
        sniffer.set_state(SnifferState::Idling);
        assert!(close(
            f64::from(entity.entity_dimension.load().height),
            1.75
        ));

        // Wind charge box starts 0.15 below its position
        let charge = at(&EntityType::WIND_CHARGE);
        assert!(close(charge.bounding_box.load().min.y, 63.85));

        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod velocity_sync_tests {
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    use super::Entity;
    use crate::entity::ai::test_support::world;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn player_motion_cutoff_and_send_filter_match_vanilla() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let player = Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::PLAYER,
        );

        // Horizontal speed squared under 9e-6 stops, 0.002 + 0.002 stays
        player.velocity.store(Vector3::new(0.002, 0.0, 0.002));
        player.check_zero_velo();
        assert_eq!(player.velocity.load(), Vector3::default());
        player.velocity.store(Vector3::new(0.0025, 0.0, 0.0025));
        player.check_zero_velo();
        assert_eq!(player.velocity.load().x, 0.0025);

        // Changes up to 1e-7 squared are not sent, stopping always is
        player.last_sent_velocity.store(Vector3::new(0.1, 0.0, 0.0));
        player.velocity.store(Vector3::new(0.1003, 0.0, 0.0));
        assert!(!player.velocity_changed_since_sent());
        player.velocity.store(Vector3::new(0.1004, 0.0, 0.0));
        assert!(player.velocity_changed_since_sent());
        player
            .last_sent_velocity
            .store(Vector3::new(0.0001, 0.0, 0.0));
        player.velocity.store(Vector3::default());
        assert!(player.velocity_changed_since_sent());

        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod cross_dimension_teleport_tests {
    use std::sync::Arc;

    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};
    use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
    use uuid::Uuid;

    use super::{Entity, RemovalReason};
    use crate::entity::ai::test_support::world_in_dimension;
    use crate::entity::r#type::from_type;
    use crate::plugin::api::events::player::player_teleport::TeleportCause;
    use crate::world::portal::TeleportTransition;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn teleport_during_end_platform_construction_supersedes_the_crossing() -> TestResult {
        use crate::entity::{EntityBase, ai::test_support};
        use crate::plugin::{
            BoxFuture, EventPriority, EventRwHandler, block::block_break::BlockBreakEvent,
        };
        use crate::server::Server;
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        struct Redirect {
            traveler: Arc<dyn EntityBase>,
            trigger: BlockPos,
            target: Vector3<f64>,
        }

        impl EventRwHandler<BlockBreakEvent> for Redirect {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut BlockBreakEvent,
            ) -> BoxFuture<'a, ()> {
                if event.block_position == self.trigger {
                    event.drop = false;
                    let entity = self.traveler.get_entity();
                    entity.teleport(self.target, None, None, &entity.world.load_full());
                }
                Box::pin(std::future::ready(()))
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let source = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let end = server.create_world("end".into(), Dimension::THE_END);
        let spawn = BlockPos::new(100, 50, 0);
        for pos in [spawn, spawn.add(0, 0, -2)] {
            let chunk = pos.chunk_position();
            end.level
                .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        end.set_block_state(
            &spawn.down(),
            Block::STONE.default_state.id,
            BlockFlags::empty(),
        );
        let id = Uuid::new_v4();
        let cow = from_type(&EntityType::COW, Vector3::new(0.5, 64.0, 0.5), &source, id);
        assert!(source.add_entity_silent(cow.clone()));
        let target = Vector3::new(5.5, 64.0, 0.5);
        server.plugin_manager.register_blocking(
            Arc::new(Redirect {
                traveler: cow.clone(),
                trigger: spawn.down(),
                target,
            }),
            EventPriority::Normal,
            None,
        );

        Entity::complete_portal_teleport(
            &source,
            &cow,
            TeleportCause::EndPortal,
            TeleportTransition::absolute(end.clone(), spawn.to_f64(), None, None),
            None,
        );
        assert_eq!(cow.get_entity().pos.load(), target);
        assert!(source.get_entity_by_uuid(id).is_some());
        assert!(end.get_entity_by_uuid(id).is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn teleport_moves_non_player_entity_across_worlds() -> TestResult {
        let overworld_dir = tempfile::tempdir()?;
        let end_dir = tempfile::tempdir()?;
        let overworld = world_in_dimension(&overworld_dir, Dimension::OVERWORLD.clone());
        let end_world = world_in_dimension(&end_dir, Dimension::THE_END.clone());

        let start = Vector3::new(0.5, 64.0, 0.5);
        let dest = Vector3::new(100.5, 50.0, 0.5);

        let vex_uuid = Uuid::new_v4();
        let vex = from_type(&EntityType::VEX, start, &overworld, vex_uuid);
        let holder = from_type(&EntityType::COW, start, &overworld, Uuid::new_v4());
        assert!(overworld.add_entity_silent(vex.clone()));
        assert!(overworld.add_entity_silent(holder.clone()));
        vex.get_mob()
            .ok_or("vex is not a mob")?
            .get_mob_entity()
            .set_target(Some(holder.clone()));
        assert!(vex.get_entity().leash_to(holder.clone()));

        vex.teleport(dest, Some(90.0), Some(15.0), end_world.clone());

        assert!(vex.get_entity().removal_reason.load() == Some(RemovalReason::ChangedDimension));
        assert!(overworld.get_entity_by_uuid(vex_uuid).is_none());
        let new_vex = end_world
            .get_entity_by_uuid(vex_uuid)
            .ok_or("vex missing in destination world")?;
        assert_ne!(new_vex.get_entity().entity_id, vex.get_entity().entity_id);
        assert!(Arc::ptr_eq(&new_vex.get_entity().world.load(), &end_world));
        assert_eq!(new_vex.get_entity().pos.load(), dest);
        assert_eq!(new_vex.get_entity().last_pos.load(), dest);
        assert_eq!(new_vex.get_entity().head_yaw.load(), 90.0);
        assert!(!new_vex.get_entity().is_leashed());
        assert!(
            new_vex
                .get_mob()
                .ok_or("new vex is not a mob")?
                .get_mob_entity()
                .get_target()
                .is_none()
        );

        let dragon_uuid = Uuid::new_v4();
        let dragon = from_type(&EntityType::ENDER_DRAGON, dest, &end_world, dragon_uuid);
        let wither = from_type(&EntityType::WITHER, dest, &end_world, Uuid::new_v4());
        assert!(end_world.add_entity_silent(dragon.clone()));
        assert!(!dragon.can_use_portal());
        assert!(!wither.can_use_portal());
        assert!(dragon.get_entity().has_line_of_sight(new_vex.get_entity()));
        assert!(!dragon.get_entity().has_line_of_sight(holder.get_entity()));
        // Vanilla `teleport` returns null when the dragon cannot change world.
        assert_eq!(
            dragon.teleport_with_cause(
                start,
                None,
                None,
                overworld.clone(),
                TeleportCause::Unknown
            ),
            None
        );
        assert!(end_world.get_entity_by_uuid(dragon_uuid).is_some());
        assert!(overworld.get_entity_by_uuid(dragon_uuid).is_none());
        assert_eq!(
            dragon.teleport_with_cause(
                start,
                None,
                None,
                end_world.clone(),
                TeleportCause::Unknown
            ),
            Some(start)
        );

        overworld.level.shutdown().await;
        end_world.level.shutdown().await;
        Ok(())
    }

    /// Vanilla `calculatePassengerTransition`: a passenger keeps its offset from the vehicle
    /// and its rotation relative to it.
    #[tokio::test]
    async fn teleport_keeps_passenger_offset_and_relative_rotation() -> TestResult {
        let overworld_dir = tempfile::tempdir()?;
        let end_dir = tempfile::tempdir()?;
        let overworld = world_in_dimension(&overworld_dir, Dimension::OVERWORLD.clone());
        let end_world = world_in_dimension(&end_dir, Dimension::THE_END.clone());

        let start = Vector3::new(0.5, 64.0, 0.5);
        let offset = Vector3::new(0.0, 1.0, 0.25);
        let dest = Vector3::new(100.5, 50.0, 0.5);

        let passenger_uuid = Uuid::new_v4();
        let vehicle = from_type(&EntityType::SPIDER, start, &overworld, Uuid::new_v4());
        let passenger = from_type(
            &EntityType::SKELETON,
            start + offset,
            &overworld,
            passenger_uuid,
        );
        assert!(overworld.add_entity_silent(vehicle.clone()));
        assert!(overworld.add_entity_silent(passenger.clone()));
        vehicle.get_entity().set_rotation(10.0, 0.0);
        passenger.get_entity().set_rotation(40.0, 20.0);
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), passenger.clone());

        vehicle.teleport(dest, Some(100.0), Some(5.0), end_world.clone());

        let new_passenger = end_world
            .get_entity_by_uuid(passenger_uuid)
            .ok_or("passenger missing in destination world")?;
        let new_passenger = new_passenger.get_entity();
        assert_eq!(new_passenger.pos.load(), dest + offset);
        assert_eq!(new_passenger.yaw.load(), 130.0);
        assert_eq!(new_passenger.pitch.load(), 25.0);
        assert!(new_passenger.has_vehicle());

        overworld.level.shutdown().await;
        end_world.level.shutdown().await;
        Ok(())
    }

    /// Vanilla `teleportSameDimension`: passengers move with the vehicle and stay mounted.
    #[tokio::test]
    async fn portal_within_a_world_moves_passengers_with_their_vehicle() -> TestResult {
        let world_dir = tempfile::tempdir()?;
        let world = world_in_dimension(&world_dir, Dimension::OVERWORLD.clone());

        let start = Vector3::new(0.5, 64.0, 0.5);
        let offset = Vector3::new(0.0, 1.0, 0.0);
        let dest = Vector3::new(40.5, 70.0, -8.5);

        let vehicle = from_type(&EntityType::SPIDER, start, &world, Uuid::new_v4());
        let passenger = from_type(
            &EntityType::SKELETON,
            start + offset,
            &world,
            Uuid::new_v4(),
        );
        assert!(world.add_entity_silent(vehicle.clone()));
        assert!(world.add_entity_silent(passenger.clone()));
        vehicle.get_entity().set_rotation(10.0, 0.0);
        passenger.get_entity().set_rotation(40.0, 0.0);
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), passenger.clone());

        Entity::complete_portal_teleport(
            &world,
            &vehicle,
            TeleportCause::NetherPortal,
            TeleportTransition {
                new_world: world.clone(),
                position: dest,
                yaw: Some(90.0),
                pitch: None,
                relative_rotation: true,
                missing_respawn_block: false,
                portal_ticket: None,
            },
            None,
        );

        assert_eq!(vehicle.get_entity().pos.load(), dest);
        assert_eq!(vehicle.get_entity().yaw.load(), 100.0);
        assert_eq!(passenger.get_entity().pos.load(), dest + offset);
        assert_eq!(passenger.get_entity().yaw.load(), 130.0);
        assert!(passenger.get_entity().has_vehicle());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn rejected_vehicle_transfer_clears_the_surviving_passenger_metadata() -> TestResult {
        use pumpkin_protocol::bedrock::client::set_actor_data::{
            MetadataValue, entity_data_flag, entity_data_key,
        };
        let source_dir = tempfile::tempdir()?;
        let destination_dir = tempfile::tempdir()?;
        let source = world_in_dimension(&source_dir, Dimension::OVERWORLD.clone());
        let destination = world_in_dimension(&destination_dir, Dimension::THE_END.clone());
        let position = Vector3::new(0.5, 65.0, 0.5);
        let id = Uuid::new_v4();
        let passenger_id = Uuid::new_v4();
        let cart = from_type(&EntityType::MINECART, position, &source, id);
        let pig = from_type(&EntityType::PIG, position, &source, passenger_id);
        let existing = from_type(&EntityType::MINECART, position, &destination, id);
        assert!(source.add_entity_silent(cart.clone()));
        assert!(source.add_entity_silent(pig.clone()));
        assert!(destination.add_entity_silent(existing.clone()));
        cart.get_entity()
            .add_passenger_silently(cart.clone(), pig.clone());
        assert!(pig.get_entity().has_vehicle());
        assert!(
            cart.get_entity()
                .teleport_and_return(position, None, None, &destination, TeleportCause::Unknown)
                .is_none()
        );
        let survivor = destination
            .get_entity_by_uuid(passenger_id)
            .ok_or("Missing transferred passenger")?;
        assert!(!survivor.get_entity().has_vehicle());
        assert!(!existing.get_entity().has_passengers());
        let metadata = survivor.get_entity().bedrock_metadata();
        let Some(MetadataValue::Int64(flags)) = metadata.0.get(&entity_data_key::FLAGS) else {
            return Err("Missing Bedrock metadata flags".into());
        };
        assert_eq!(*flags & (1i64 << entity_data_flag::RIDING), 0);
        source.level.shutdown().await;
        destination.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn entering_the_nether_needs_the_gamerule_and_keeps_the_exit_loaded() -> TestResult {
        let overworld_dir = tempfile::tempdir()?;
        let nether_dir = tempfile::tempdir()?;
        let overworld = world_in_dimension(&overworld_dir, Dimension::OVERWORLD.clone());
        let nether = world_in_dimension(&nether_dir, Dimension::THE_NETHER.clone());

        let start = Vector3::new(0.5, 64.0, 0.5);
        let exit = BlockPos::new(200, 64, 0);
        let cow = from_type(&EntityType::COW, start, &overworld, Uuid::new_v4());
        assert!(overworld.add_entity_silent(cow.clone()));
        cow.get_entity()
            .velocity
            .store(Vector3::new(0.0, 0.25, 0.5));
        let enter = |allowed: bool| {
            overworld.set_game_rule(
                &GameRule::AllowEnteringNetherUsingPortals,
                GameRuleValue::Bool(allowed),
            );
            let mut transition =
                TeleportTransition::absolute(nether.clone(), start, Some(90.0), None);
            transition.relative_rotation = true;
            transition.portal_ticket = Some(exit);
            Entity::complete_portal_teleport(
                &overworld,
                &cow,
                TeleportCause::NetherPortal,
                transition,
                None,
            );
        };

        enter(false);
        assert!(nether.entities.load().is_empty());
        assert!(!nether.has_portal_ticket(exit.chunk_position()));

        enter(true);
        assert_eq!(nether.entities.load().len(), 1);
        assert!(nether.has_portal_ticket(exit.chunk_position()));
        let movement = nether.entities.load()[0].get_entity().velocity.load();
        assert!((movement - Vector3::new(-0.5, 0.25, 0.0)).length() < 1.0e-6);

        overworld.level.shutdown().await;
        nether.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn teleport_moves_nested_passengers_and_dismounts_solo_rider() -> TestResult {
        let overworld_dir = tempfile::tempdir()?;
        let end_dir = tempfile::tempdir()?;
        let overworld = world_in_dimension(&overworld_dir, Dimension::OVERWORLD.clone());
        let end_world = world_in_dimension(&end_dir, Dimension::THE_END.clone());

        let start = Vector3::new(0.5, 64.0, 0.5);
        let dest = Vector3::new(100.5, 50.0, 0.5);

        let vehicle_uuid = Uuid::new_v4();
        let passenger_uuid = Uuid::new_v4();
        let nested_uuid = Uuid::new_v4();
        let vehicle = from_type(&EntityType::SPIDER, start, &overworld, vehicle_uuid);
        let passenger = from_type(&EntityType::SKELETON, start, &overworld, passenger_uuid);
        let nested = from_type(&EntityType::VEX, start, &overworld, nested_uuid);
        assert!(overworld.add_entity_silent(vehicle.clone()));
        assert!(overworld.add_entity_silent(passenger.clone()));
        assert!(overworld.add_entity_silent(nested.clone()));
        vehicle
            .get_entity()
            .add_passenger_silently(vehicle.clone(), passenger.clone());
        passenger
            .get_entity()
            .add_passenger_silently(passenger.clone(), nested.clone());

        vehicle.teleport(dest, Some(45.0), None, end_world.clone());

        for (old, uuid) in [
            (&vehicle, vehicle_uuid),
            (&passenger, passenger_uuid),
            (&nested, nested_uuid),
        ] {
            assert!(
                old.get_entity().removal_reason.load() == Some(RemovalReason::ChangedDimension)
            );
            assert!(overworld.get_entity_by_uuid(uuid).is_none());
            let transferred = end_world
                .get_entity_by_uuid(uuid)
                .ok_or("stack entity missing in destination world")?;
            assert!(Arc::ptr_eq(
                &transferred.get_entity().world.load(),
                &end_world
            ));
            assert_eq!(transferred.get_entity().pos.load(), dest);
        }
        let new_passenger = end_world
            .get_entity_by_uuid(passenger_uuid)
            .ok_or("passenger missing")?;
        let new_nested = end_world
            .get_entity_by_uuid(nested_uuid)
            .ok_or("nested missing")?;
        assert!(new_passenger.get_entity().has_vehicle());
        assert!(new_nested.get_entity().has_vehicle());

        new_nested.teleport(start, None, None, overworld.clone());
        assert!(
            new_nested.get_entity().removal_reason.load() == Some(RemovalReason::ChangedDimension)
        );
        assert!(end_world.get_entity_by_uuid(nested_uuid).is_none());
        let returned_nested = overworld
            .get_entity_by_uuid(nested_uuid)
            .ok_or("nested missing back in overworld")?;
        assert!(!returned_nested.get_entity().has_vehicle());
        assert!(!new_passenger.get_entity().has_passengers());

        overworld.level.shutdown().await;
        end_world.level.shutdown().await;
        Ok(())
    }
}
