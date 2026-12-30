//! Keeps each player up to date with the entities they can see.
//!
//! A player can walk into range of a stationary mob just as easily as the
//! mob can walk into range of the player. The tracker checks both kinds of
//! movement. It checks each moving entity against all players in the batch,
//! then checks stationary entities against just the players who moved.
//!
//! # Pairing an entity with a player
//!
//! A pairing starts when the tracker sends the entity's spawn data to a
//! player. The player's chunk packet must come first, even when the entity
//! is already close enough to see. While the pairing lasts, the player
//! receives changes to the entity, such as movement and equipment updates.
//! When the entity leaves view, the tracker sends a removal.
//!
//! # Tracking across regions
//!
//! A player can see into several regions. After a move, the tracker also
//! needs the regions of entities the player used to see, so it can remove
//! them from the client. The world groups these updates by the regions they
//! share.
//!
//! Even in a region that nobody is watching, the tracker still records
//! movement and counts ticks between updates. The region can do this work
//! on its own until a player comes into view.

use std::cell::{Cell, OnceCell};
use std::collections::VecDeque;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{self, Relaxed},
};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};

use bytes::{BufMut, Bytes};
use crossbeam::atomic::AtomicCell;
use dashmap::DashMap;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::{data_component_impl::EquipmentSlot, entity::EntityType, item_stack::ItemStack};
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_protocol::bedrock::client::level_event::CVibrationSignal;
use pumpkin_protocol::bedrock::client::move_actor_delta::{
    CMoveActorDelta, MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW, MOVE_ACTOR_DELTA_FLAG_HAS_PITCH,
    MOVE_ACTOR_DELTA_FLAG_HAS_X, MOVE_ACTOR_DELTA_FLAG_HAS_Y, MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
    MOVE_ACTOR_DELTA_FLAG_HAS_Z, MOVE_ACTOR_DELTA_FLAG_ON_GROUND,
};
use pumpkin_protocol::bedrock::client::player_list::CPlayerList;
use pumpkin_protocol::bedrock::client::remove_actor::CRemoveActor;
use pumpkin_protocol::bedrock::client::set_actor_data::{
    CSetActorData, PropertySyncData, SyncedActorDataList,
};
use pumpkin_protocol::bedrock::client::{CSetActorLink, CSetActorMotion};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::codec::{var_uint::VarUInt, var_ulong::VarULong};
use pumpkin_protocol::java::client::play::{
    CEntityPositionSync, CEntityVelocity, CHeadRot, CMoveMinecartAlongTrack, CProjectilePower,
    CRemoveEntities, CSetEntityMetadata, CSetEquipment, CSetPassengers, CUpdateEntityPos,
    CUpdateEntityPosRot, CUpdateEntityRot, Metadata, MinecartStep,
};
use pumpkin_protocol::ser::{NetworkReadExt, WritingError};
use pumpkin_protocol::serial::{PacketRead, PacketWrite};
use pumpkin_protocol::{BClientPacket, ClientPacket, Packet, packet::MultiVersionJavaPacket};
use pumpkin_scheduler::{RegionContext, RegionRoute, RegionScheduler, SchedulerError};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{pack_degrees, position::chunk_section_from_pos};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::decoration::item_frame::ItemFrameEntity;
use crate::entity::vehicle::boat::BoatEntity;
use crate::entity::{Entity, EntityBase};
use crate::entity::{living::LivingEntity, player::Player};
use crate::net::java::JavaClient;
use crate::net::{ClientPlatform, bedrock::BedrockClient};
use crate::world::World;
use crate::world::chunker::get_view_distance;

/// Vanilla `ServerEntity.sendChanges`: framed maps are synced every 10 tracker ticks.
const ITEM_FRAME_MAP_UPDATE_INTERVAL: u32 = 10;

/// Vanilla `VecDeltaCodec`: round endpoints separately so consecutive steps
/// share the same encoded coordinate. An oversized delta requires a full sync.
pub(crate) fn packed_delta(base: Vector3<f64>, pos: Vector3<f64>) -> Option<Vector3<i16>> {
    fn encode(value: f64) -> i64 {
        const TRUNCATION_STEPS: f64 = 4096.0;
        let scaled = value * TRUNCATION_STEPS;
        // Java Math.round resolves negative ties toward positive infinity.
        if scaled.fract() == -0.5 {
            scaled.ceil() as i64
        } else {
            scaled.round() as i64
        }
    }
    let axis = |from, to| i16::try_from(encode(to).checked_sub(encode(from))?).ok();
    Some(Vector3::new(
        axis(base.x, pos.x)?,
        axis(base.y, pos.y)?,
        axis(base.z, pos.z)?,
    ))
}

/// Vanilla `ServerEntity.sendChanges` packet choice.
#[derive(Clone, Copy)]
enum MoveSync {
    Pos(Vector3<i16>),
    Rot,
    PosRot(Vector3<i16>),
    Absolute,
}

impl MoveSync {
    const fn sends_position(self) -> bool {
        !matches!(self, Self::Rot)
    }

    const fn sends_rotation(self) -> bool {
        !matches!(self, Self::Pos(_))
    }
}

#[derive(Clone, Copy)]
struct PlayerViewSnapshot<'a> {
    player: &'a Arc<Player>,
    entity_id: i32,
    pos: Vector3<f64>,
    watched: Cylindrical,
    view_distance: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BedrockUpdate {
    Hand(u8),
    Armor,
    Effect(i32),
    Link {
        vehicle: i64,
        rider: i64,
        replacement_role: Option<u8>,
        keep_unlinks: bool,
    },
}

impl BedrockUpdate {
    fn overlaps(self, entity_id: i32, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::bedrock::client::{
            CMobEffect, mob_armor_equipment::CMobArmorEquipment, mob_equipment::CMobEquipment,
        };
        let Ok(packet) = VarUInt::read(&mut payload) else {
            return false;
        };
        if !matches!(self, Self::Link { .. })
            && !VarULong::read(&mut payload).is_ok_and(|actor| actor.0 == entity_id as u64)
        {
            return false;
        }
        let id = packet.0 as i32;
        match self {
            Self::Link {
                vehicle,
                rider,
                replacement_role,
                keep_unlinks,
            } => {
                id == pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID
                    && VarLong::read(&mut payload).is_ok_and(|id| id.0 == vehicle)
                    && VarLong::read(&mut payload).is_ok_and(|id| id.0 == rider)
                    && u8::read(&mut payload).is_ok_and(|kind| {
                        (kind != 0 || !keep_unlinks) && Some(kind) != replacement_role
                    })
            }
            // MobEquipment ends in the inventory container ID.
            Self::Hand(container) => {
                id == CMobEquipment::PACKET_ID && payload.last() == Some(&container)
            }
            Self::Armor => id == CMobArmorEquipment::PACKET_ID,
            Self::Effect(effect) => {
                id == CMobEffect::PACKET_ID
                    && u8::read(&mut payload).is_ok()
                    && VarInt::read(&mut payload).is_ok_and(|e| e.0 == effect)
            }
        }
    }
}

/// Replaceable metadata belongs to one pairing. A new pairing gets a complete
/// snapshot from `AddActor`, even if the previous client rejected an update.
#[derive(Default)]
pub(crate) struct PendingActorData {
    updates: Mutex<FxHashMap<Uuid, PendingUpdate>>,
}

struct PendingUpdate {
    viewer: std::sync::Weak<TrackingViewer>,
    packet: Arc<CSetActorData>,
    retries: u8,
    skip_ticks: u8,
}

impl PendingActorData {
    fn updates(&self) -> std::sync::MutexGuard<'_, FxHashMap<Uuid, PendingUpdate>> {
        self.updates.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn retry(&self, world: &World, id: i32) {
        if self.updates().is_empty() {
            return;
        }
        if let Some(tracked) = world.entity_tracker.get_tracked_entity(id) {
            self.send(&tracked, None);
        } else {
            self.updates().clear();
        }
    }

    pub(crate) fn send(&self, tracked: &TrackedEntity, data: Option<&SyncedActorDataList>) {
        let packet_for = |actor_data| {
            Arc::new(CSetActorData {
                target_runtime_id: VarULong(tracked.entity_id as u64),
                actor_data,
                synced_properties: PropertySyncData::default(),
                tick: VarULong(0),
            })
        };
        let fresh = data.cloned().map(packet_for);
        let viewers = tracked.bedrock_watchers_snapshot();
        let mut pending = self.updates();
        pending.retain(|_, entry| entry.viewer.strong_count() > 0);
        let mut sends = Vec::new();
        for viewer in viewers {
            let id = viewer.player.gameprofile.id;
            let spawn_queued = viewer.spawn_queued.load(Ordering::Acquire);
            let pairing = Arc::downgrade(&viewer);
            let previous = pending
                .get_mut(&id)
                .filter(|old| old.viewer.ptr_eq(&pairing));
            let packet = if let Some(fresh) = &fresh {
                let packet = previous.map_or_else(
                    || fresh.clone(),
                    |old| {
                        let mut merged = old.packet.actor_data.clone();
                        merged.0.extend(fresh.actor_data.0.clone());
                        packet_for(merged)
                    },
                );
                pending.insert(
                    id,
                    PendingUpdate {
                        viewer: pairing,
                        packet: packet.clone(),
                        retries: 0,
                        skip_ticks: 0,
                    },
                );
                packet
            } else if let Some(old) = previous {
                if !spawn_queued {
                    continue;
                }
                // Retry promptly after transient rejection. A persistent veto
                // should cost at most one attempt per second after two retries.
                if old.skip_ticks > 0 {
                    old.skip_ticks -= 1;
                    continue;
                }
                old.retries = old.retries.saturating_add(1);
                if old.retries >= 2 {
                    old.skip_ticks = 19;
                }
                old.packet.clone()
            } else {
                continue;
            };
            // An AddActor observer can synchronously publish newer metadata.
            // Keep it pending until this pairing has actually queued the actor.
            if spawn_queued {
                sends.push((viewer, packet));
            }
        }
        drop(pending);
        for (viewer, packet) in sends {
            let id = viewer.player.gameprofile.id;
            let current = |updates: &FxHashMap<Uuid, PendingUpdate>| {
                updates
                    .get(&id)
                    .is_some_and(|update| Arc::ptr_eq(&update.packet, &packet))
            };
            if !current(&self.updates()) {
                continue;
            }
            // Observers run before the guard is acquired. A nested update
            // supersedes the older packet through enqueue and acknowledgment.
            let sent = tracked.send_bedrock_viewer(&viewer, packet.as_ref(), || {
                let updates = self.updates();
                current(&updates).then_some(updates)
            });
            if sent {
                let mut updates = self.updates();
                if current(&updates) {
                    updates.remove(&id);
                }
            }
        }
    }
}

struct TrackingUpdate<'a> {
    entity: &'a Entity,
    world: &'a World,
    position: Vector3<f64>,
    // Java tracks hanging entities by their attachment block, not their physical center.
    tracking_position: Vector3<f64>,
    teleport_epoch: u64,
    riding_revision: u64,
}

impl TrackingUpdate<'_> {
    fn lock_if_current(&self) -> Option<impl Sized + '_> {
        let motion_guard = self
            .entity
            .lock_vehicle_motion_if_current(self.teleport_epoch)?;
        (!self.entity.is_removed()
            && std::ptr::eq(self.entity.world.load().as_ref(), self.world)
            && self.entity.pos.load() == self.position
            && self.entity.riding_revision() == self.riding_revision)
            .then_some(motion_guard)
    }
}

const MAX_RELATIVE_MOVE_TICKS: u32 = 400;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PositionSync {
    Current,
    Deferred,
    AwaitingWriter,
    Cancelled,
}

/// Tracks one entity's viewers and the state used to compute its next update.
///
/// Changes in visibility go through [`Self::update_player`] or [`Self::update_players`]
/// so each new viewer receives the entity's initial state before later changes.
pub struct TrackedEntity {
    pub entity: Arc<dyn EntityBase>,
    pub entity_id: i32,
    pub tracking_range: u32,
    pub update_interval: u32,
    pub track_deltas: bool,
    seen_by: RwLock<FxHashMap<Uuid, Arc<TrackingViewer>>>,
    next_viewer_generation: AtomicU64,
    deferred_player_moves: AtomicBool,
    retired: AtomicBool,
    pairing_equipment: Mutex<EquipmentPairings>,
    equipment_retry_pending: AtomicBool,
    effect_retries: Mutex<FxHashMap<Uuid, Weak<TrackingViewer>>>,
    effect_retry_pending: AtomicBool,
    passenger_retries: Mutex<FxHashMap<(Uuid, bool), PassengerPairingRetry>>,
    passenger_retry_pending: AtomicBool,
    /// Bedrock players in `seen_by`.
    bedrock_watchers: AtomicU32,
    pub last_section_pos: AtomicCell<Vector3<i32>>,
    pos_dirty: AtomicBool,
    tick_count: AtomicU32,
    teleport_delay: AtomicU32,
    java_move_needs_repair: AtomicBool,
    java_head_yaw_needs_repair: AtomicBool,
    velocity_needs_repair: AtomicBool,
    bedrock_impulse_sequence: AtomicU64,
    bedrock_impulse_retries: Mutex<FxHashMap<Uuid, BedrockImpulse>>,
    was_on_ground: AtomicBool,
    was_riding: AtomicBool,
    bedrock_pos: AtomicCell<Vector3<f64>>,
    bedrock_move_needs_repair: AtomicBool,
    /// Packed pitch, yaw, head yaw.
    bedrock_rot: AtomicCell<[u8; 3]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewerSession {
    viewer: Uuid,
    generation: u64,
}

#[derive(Clone, Copy)]
struct BedrockImpulse {
    sequence: u64,
    generation: u64,
    motion_epoch: u64,
    rider_revision: u64,
    rider_teleport: i32,
    tick: Option<VarULong>,
    position: Vector3<f64>,
    velocity: Vector3<f64>,
}

#[derive(Clone, Copy)]
struct PassengerUpdate<'a> {
    ids: &'a [VarInt],
    links: &'a [Option<CSetActorLink>],
}

struct PassengerPairingRetry {
    viewer: Weak<TrackingViewer>,
    rider_side: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassengerSnapshot {
    Finished,
    Changed,
    Busy,
}

pub(crate) struct TrackingViewer {
    position_sync: AtomicCell<PositionSync>,
    position_result: AtomicCell<Option<tokio::sync::oneshot::Receiver<bool>>>,

    // A nested promotion can reach this viewer while the old seat packet is being observed.
    last_live_link: Mutex<Option<(i64, u64, u8)>>,
    spawn_queued: AtomicBool,
    forgotten: AtomicBool,
    pub(crate) player: Arc<Player>,
    generation: u64,
}

impl TrackingViewer {
    fn session(&self) -> ViewerSession {
        ViewerSession {
            viewer: self.player.gameprofile.id,
            generation: self.generation,
        }
    }
}

pub(crate) struct EquippedStacks<'a> {
    gear: std::sync::MutexGuard<'a, EntityEquipment>,
    player_main: Option<(
        &'a PlayerInventory,
        std::sync::RwLockReadGuard<'a, [ItemStack; PlayerInventory::MAIN_SIZE]>,
    )>,
}

impl<'a> EquippedStacks<'a> {
    pub(crate) fn lock(living: &'a LivingEntity, player: Option<&'a Player>) -> Self {
        let player_main = player.map(|player| {
            let inventory = player.inventory().as_ref();
            (
                inventory,
                inventory
                    .main_inventory
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        });
        let gear = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self { gear, player_main }
    }

    pub(crate) fn get(&self, slot: &EquipmentSlot) -> Option<&ItemStack> {
        if *slot == EquipmentSlot::MAIN_HAND
            && let Some((inventory, main)) = &self.player_main
        {
            main.get(inventory.get_selected_slot() as usize)
        } else {
            self.gear.equipment.get(slot)
        }
    }

    pub(crate) fn matches(
        &self,
        slot: &EquipmentSlot,
        snapshot: Option<&ItemStack>,
        bedrock: bool,
    ) -> bool {
        TrackedEntity::equipment_stacks_match(self.get(slot), snapshot, bedrock)
    }
}

struct JavaEquipmentUpdate {
    slots: Vec<EquipmentSlot>,
    packet: CSetEquipment,
    data: Bytes,
}

type EquipmentPairings = FxHashMap<Uuid, EquipmentPairingState>;

struct EquipmentPairingState {
    viewer: Arc<Player>,
    generation: u64,
    java_items: FxHashMap<i8, ItemStack>,
    bedrock_items: FxHashMap<BedrockUpdate, Bytes>,
    pending: Vec<EquipmentSlot>,
    needs_snapshot: bool,
    retry_in_flight: bool,
    spawned: bool,
}

struct EquipmentPairing<'a> {
    tracker: &'a TrackedEntity,
    session: ViewerSession,
}

struct EquipmentPairingRetry {
    player: Arc<Player>,
    session: ViewerSession,
    slots: Vec<EquipmentSlot>,
    needs_snapshot: bool,
}

impl Drop for EquipmentPairing<'_> {
    fn drop(&mut self) {
        let mut pairings = self.tracker.lock_equipment_pairings();
        if let std::collections::hash_map::Entry::Occupied(entry) =
            pairings.entry(self.session.viewer)
            && entry.get().generation == self.session.generation
            && entry.get().pending.is_empty()
            && !entry.get().needs_snapshot
            && !entry.get().retry_in_flight
        {
            entry.remove();
        }
    }
}

impl TrackedEntity {
    #[must_use]
    pub fn new(
        entity: Arc<dyn EntityBase>,
        range: u32,
        update_interval: u32,
        track_deltas: bool,
    ) -> Self {
        let base = entity.get_entity();
        let entity_id = base.entity_id;
        let pos = entity.tracking_position();
        let on_ground = base.on_ground.load(Relaxed);
        let bedrock_pos = entity.bedrock_pos();
        let rot = [
            pack_degrees(base.pitch.load()),
            pack_degrees(base.yaw.load()),
            pack_degrees(base.head_yaw.load()),
        ];
        let bedrock_rot = [
            rot[0],
            pack_degrees(base.yaw.load() + base.bedrock_yaw_offset()),
            pack_degrees(base.head_yaw.load() + base.bedrock_yaw_offset()),
        ];
        // Vanilla `ServerEntity` ctor: sync state starts at the current values.
        base.last_sent_pos.store(pos);
        base.last_sent_velocity.store(base.velocity.load());
        base.last_sent_pitch.store(rot[0], Relaxed);
        base.last_sent_yaw.store(rot[1], Relaxed);
        base.last_sent_head_yaw.store(rot[2], Relaxed);
        let last_section_pos = chunk_section_from_pos(&base.block_pos.load());
        Self {
            entity,
            entity_id,
            tracking_range: range,
            update_interval,
            track_deltas,
            seen_by: RwLock::default(),
            next_viewer_generation: AtomicU64::new(0),
            deferred_player_moves: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            pairing_equipment: Mutex::default(),
            equipment_retry_pending: AtomicBool::new(false),
            effect_retries: Mutex::default(),
            effect_retry_pending: AtomicBool::new(false),
            passenger_retries: Mutex::default(),
            passenger_retry_pending: AtomicBool::new(false),
            bedrock_watchers: AtomicU32::new(0),
            last_section_pos: AtomicCell::new(last_section_pos),
            pos_dirty: AtomicBool::new(false),
            tick_count: AtomicU32::new(0),
            teleport_delay: AtomicU32::new(0),
            java_move_needs_repair: AtomicBool::new(false),
            java_head_yaw_needs_repair: AtomicBool::new(false),
            velocity_needs_repair: AtomicBool::new(false),
            bedrock_impulse_sequence: AtomicU64::new(0),
            bedrock_impulse_retries: Mutex::default(),
            was_on_ground: AtomicBool::new(on_ground),
            was_riding: AtomicBool::new(false),
            bedrock_pos: AtomicCell::new(bedrock_pos),
            bedrock_move_needs_repair: AtomicBool::new(false),
            bedrock_rot: AtomicCell::new(bedrock_rot),
        }
    }

    #[must_use]
    pub fn has_bedrock_watchers(&self) -> bool {
        self.bedrock_watchers.load(Relaxed) > 0
    }

    fn bedrock_watchers_snapshot(&self) -> Vec<Arc<TrackingViewer>> {
        if !self.has_bedrock_watchers() {
            return Vec::new();
        }
        self.seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|viewer| viewer.player.client.bedrock().is_some())
            .cloned()
            .collect()
    }

    pub(crate) fn bedrock_viewer_sessions(
        &self,
    ) -> impl Iterator<Item = (Arc<Player>, ViewerSession)> {
        self.bedrock_watchers_snapshot().into_iter().map(|viewer| {
            let session = viewer.session();
            (viewer.player.clone(), session)
        })
    }

    fn entered_chunk(&self) -> Option<Vector2<i32>> {
        let old = self.last_section_pos.load();
        let current = self.entity.get_entity().chunk_pos.load();
        (old.x != current.x || old.z != current.y).then_some(current)
    }

    #[must_use]
    pub fn has_viewers(&self) -> bool {
        !self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    #[must_use]
    pub fn is_seen_by(&self, uuid: &Uuid) -> bool {
        self.seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(uuid)
    }

    /// Vanilla `ServerEntity.sendChanges`. Non-player entities only.
    pub fn send_changes(&self, world: &World) {
        let entity = self.entity.get_entity();
        let update = TrackingUpdate {
            entity,
            world,
            teleport_epoch: entity.vehicle_motion_epoch(),
            riding_revision: entity.riding_revision(),
            position: entity.pos.load(),
            tracking_position: self.entity.tracking_position(),
        };
        self.send_bedrock_move(&update);
        if update.lock_if_current().is_none() {
            return;
        }
        let interval = self.update_interval.max(1);
        let force_position = entity.sync_position.swap(false, Ordering::SeqCst);
        let tick = self.next_update_tick(interval, force_position);
        if tick.is_multiple_of(ITEM_FRAME_MAP_UPDATE_INTERVAL)
            && let Some(frame) = self.entity.cast_any().downcast_ref::<ItemFrameEntity>()
        {
            frame.send_map_data(world);
        }
        let needs_sync = entity.velocity_dirty.swap(false, Ordering::SeqCst);
        // Head yaw stays live every tick, only position/rotation sync is throttled.
        if tick.is_multiple_of(interval) || needs_sync || entity.synched_data.is_dirty() {
            let yaw = pack_degrees(entity.yaw.load());
            let pitch = pack_degrees(entity.pitch.load());
            let rot_changed = yaw != entity.last_sent_yaw.load(Relaxed)
                || pitch != entity.last_sent_pitch.load(Relaxed);

            let steps = {
                let Some(_motion_guard) = update.lock_if_current() else {
                    return;
                };
                self.entity.take_minecart_lerp_steps(update.teleport_epoch)
            };
            if self.entity.is_passenger() {
                if !self.send_passenger_move(&update, yaw, pitch, rot_changed) {
                    return;
                }
            } else if let Some(steps) = steps {
                let repair = self.java_move_needs_repair.swap(false, Relaxed);
                entity.send_dirty_entity_data();
                let sent = if repair {
                    // Absolute position repairs are available to older viewers
                    // that do not support minecart track steps.
                    self.send_move(
                        &update,
                        MoveSync::Absolute,
                        yaw,
                        pitch,
                        entity.on_ground.load(Relaxed),
                        repair,
                    )
                } else {
                    self.send_minecart_steps(
                        &update,
                        &steps,
                        tick,
                        rot_changed,
                        force_position || self.was_riding.load(Relaxed),
                    )
                };
                let Some(_motion_guard) = update.lock_if_current() else {
                    self.request_absolute_position();
                    return;
                };
                if !sent {
                    self.retry_java_move(repair);
                }
                entity.last_sent_pos.store(update.tracking_position);
                entity.last_sent_yaw.store(yaw, Relaxed);
                entity.last_sent_pitch.store(pitch, Relaxed);
                self.was_riding.store(false, Relaxed);
            } else if !self.send_regular_move(&update, tick, needs_sync, rot_changed, yaw, pitch) {
                return;
            }
        }

        self.retry_bedrock_impulses(&update);

        // Vanilla `ServerEntity.sendChanges`: after the needsSync block, `syncVelocity`
        // (`hurtMarked`) sends motion to tracking players (and self, for players).
        if entity.sync_velocity.swap(false, Ordering::SeqCst)
            || self.velocity_needs_repair.load(Relaxed)
        {
            self.send_motion(&update, needs_sync, None);
        }
        // Java `CHeadRot` is per-tick. Bedrock watchers of this entity get head yaw from
        // `send_bedrock_move` (`MoveActorDelta` HAS_HEAD_YAW), not from this packet.
        let head_yaw = pack_degrees(entity.head_yaw.load());
        let repair = self.java_head_yaw_needs_repair.swap(false, Relaxed);
        if repair || head_yaw != entity.last_sent_head_yaw.load(Relaxed) {
            let sent = self.send_java_update(
                &CHeadRot::new(VarInt(self.entity_id), head_yaw),
                &update,
                |tracker| tracker.java_head_yaw_needs_repair.store(true, Relaxed),
            );
            if let Some(_motion_guard) = update.lock_if_current()
                && (!repair || sent)
            {
                entity.last_sent_head_yaw.store(head_yaw, Relaxed);
            } else {
                self.java_head_yaw_needs_repair.store(true, Relaxed);
            }
        }
    }

    fn next_update_tick(&self, interval: u32, force_position: bool) -> u32 {
        if force_position {
            // Java `UpdateInterval.nextInterval` advances even when this tick was due.
            let next_interval = |tick: u32| tick.wrapping_add(interval - tick % interval);
            let previous = self
                .tick_count
                .update(Relaxed, Relaxed, |tick| next_interval(tick).wrapping_add(1));
            next_interval(previous)
        } else {
            self.tick_count.fetch_add(1, Relaxed)
        }
    }

    fn send_passenger_move(
        &self,
        update: &TrackingUpdate<'_>,
        yaw: u8,
        pitch: u8,
        rot_changed: bool,
    ) -> bool {
        let entity = update.entity;
        let repair = self.java_move_needs_repair.swap(false, Relaxed);
        let send_rotation = rot_changed || repair;
        let sent = !send_rotation
            || self.send_move(
                update,
                MoveSync::Rot,
                yaw,
                pitch,
                entity.on_ground.load(Relaxed),
                repair,
            );
        if update.lock_if_current().is_none() {
            self.recover_partial_move(send_rotation);
            return false;
        }
        entity.send_dirty_entity_data();
        let Some(_motion_guard) = update.lock_if_current() else {
            self.recover_partial_move(send_rotation);
            return false;
        };
        if !sent {
            self.retry_java_move(repair);
        } else if send_rotation {
            entity.last_sent_yaw.store(yaw, Relaxed);
            entity.last_sent_pitch.store(pitch, Relaxed);
        }
        entity.last_sent_pos.store(update.tracking_position);
        self.was_riding.store(true, Relaxed);
        true
    }

    fn send_regular_move(
        &self,
        update: &TrackingUpdate<'_>,
        tick: u32,
        needs_sync: bool,
        rot_changed: bool,
        yaw: u8,
        pitch: u8,
    ) -> bool {
        let entity = update.entity;
        let on_ground = entity.on_ground.load(Relaxed);
        let repair = self.java_move_needs_repair.swap(false, Relaxed);
        let teleport_delay = if repair {
            MAX_RELATIVE_MOVE_TICKS + 1
        } else {
            self.teleport_delay.load(Relaxed).wrapping_add(1)
        };
        let sync = self.pick_move(update, tick, rot_changed, on_ground, teleport_delay);
        if needs_sync || self.track_deltas || entity.is_fall_flying() {
            self.send_motion(
                update,
                needs_sync,
                self.entity.projectile_acceleration_power(),
            );
        }
        let sent =
            sync.is_none_or(|sync| self.send_move(update, sync, yaw, pitch, on_ground, repair));
        if update.lock_if_current().is_none() {
            self.recover_partial_move(sync.is_some());
            return false;
        }
        entity.send_dirty_entity_data();
        let Some(_motion_guard) = update.lock_if_current() else {
            self.recover_partial_move(sync.is_some());
            return false;
        };
        if !sent {
            self.retry_java_move(repair);
        }
        if matches!(sync, Some(MoveSync::Absolute)) {
            self.was_on_ground.store(on_ground, Relaxed);
            self.teleport_delay.store(0, Relaxed);
        } else {
            self.teleport_delay.store(teleport_delay, Relaxed);
        }
        if let Some(sync) = sync {
            if sync.sends_position() {
                entity.last_sent_pos.store(update.tracking_position);
            }
            if sync.sends_rotation() {
                entity.last_sent_yaw.store(yaw, Relaxed);
                entity.last_sent_pitch.store(pitch, Relaxed);
            }
        }
        self.was_riding.store(false, Relaxed);
        true
    }

    fn recover_partial_move(&self, sent_motion: bool) {
        if sent_motion {
            self.request_absolute_position();
        }
    }

    fn retry_java_move(&self, repairing: bool) {
        if repairing {
            // A persistent packet veto must not force a position update every tick.
            self.java_move_needs_repair.store(true, Relaxed);
        } else {
            self.request_absolute_position();
        }
    }

    pub(crate) fn request_absolute_position(&self) {
        self.java_move_needs_repair.store(true, Relaxed);
        self.entity
            .get_entity()
            .sync_position
            .store(true, Ordering::SeqCst);
    }

    fn pick_move(
        &self,
        update: &TrackingUpdate<'_>,
        tick: u32,
        rot_changed: bool,
        on_ground: bool,
        teleport_delay: u32,
    ) -> Option<MoveSync> {
        let pos = update.tracking_position;
        let base = update.entity.last_sent_pos.load();
        let send_pos = (pos - base).length_squared() >= f64::from(7.629_394_5e-6f32)
            || tick.is_multiple_of(60);
        let delta = packed_delta(base, pos);
        let is_arrow = [
            &EntityType::ARROW,
            &EntityType::SPECTRAL_ARROW,
            &EntityType::TRIDENT,
        ]
        .contains(&update.entity.entity_type);

        match delta {
            Some(delta)
                if !update.entity.requires_precise_position.load(Relaxed)
                    && teleport_delay <= MAX_RELATIVE_MOVE_TICKS
                    && !self.was_riding.load(Relaxed)
                    && self.was_on_ground.load(Relaxed) == on_ground =>
            {
                if (send_pos && rot_changed) || is_arrow {
                    Some(MoveSync::PosRot(delta))
                } else if send_pos {
                    Some(MoveSync::Pos(delta))
                } else if rot_changed {
                    Some(MoveSync::Rot)
                } else {
                    None
                }
            }
            _ => Some(MoveSync::Absolute),
        }
    }

    /// Vanilla `handleMinecartPosRot`: experimental carts move along their track steps.
    fn send_minecart_steps(
        &self,
        update: &TrackingUpdate<'_>,
        steps: &[MinecartStep],
        tick: u32,
        rot_changed: bool,
        force_position: bool,
    ) -> bool {
        let entity = update.entity;
        let id = VarInt(self.entity_id);
        if steps
            .last()
            .is_some_and(|step| step.position == update.position)
        {
            return self.send_java_update(
                &CMoveMinecartAlongTrack::new(id, steps),
                update,
                Self::request_absolute_position,
            );
        }
        let velocity = entity.velocity.load();
        // Vanilla never updates `lastSentMovement` here.
        let velocity_changed =
            velocity.squared_distance_to_vec(&entity.last_sent_velocity.load()) > 1.0e-7;
        let pos_changed = (update.position - entity.last_sent_pos.load()).length_squared()
            >= f64::from(7.629_394_5e-6f32);
        if force_position
            || !steps.is_empty()
            || pos_changed
            || tick.is_multiple_of(60)
            || rot_changed
            || velocity_changed
        {
            let step = MinecartStep {
                position: update.position,
                movement: velocity,
                yaw: entity.yaw.load(),
                pitch: entity.pitch.load(),
                weight: 1.0,
            };
            self.send_java_update(
                &CMoveMinecartAlongTrack::new(id, &[step]),
                update,
                Self::request_absolute_position,
            )
        } else {
            true
        }
    }

    fn send_motion(
        &self,
        update: &TrackingUpdate<'_>,
        explicit: bool,
        projectile_power: Option<f64>,
    ) {
        let entity = update.entity;
        let repair = self.velocity_needs_repair.swap(false, Relaxed);
        if repair || entity.velocity_changed_since_sent() {
            let velocity = entity.velocity.load();

            let motion = CEntityVelocity::new(VarInt(self.entity_id), velocity);
            let java_sent = if let Some(power) = projectile_power {
                let Some(_motion_guard) = update.lock_if_current() else {
                    self.velocity_needs_repair.store(true, Relaxed);
                    return;
                };
                self.send_projectile_motion(&motion, power);
                true
            } else {
                self.send_java_update(&motion, update, |tracker| {
                    tracker.velocity_needs_repair.store(true, Relaxed);
                })
            };
            let bedrock_sent = if explicit && entity.entity_type.boat.is_some() {
                self.send_bedrock_impulse(update, velocity);
                true
            } else {
                self.send_bedrock_motion(update, velocity)
            };
            if let Some(_motion_guard) = update.lock_if_current()
                && (!repair || (java_sent && bedrock_sent))
            {
                entity.last_sent_velocity.store(velocity);
            } else {
                self.velocity_needs_repair.store(true, Relaxed);
            }
        }
    }

    /// Java `ServerEntity.sendChanges` sends motion and acceleration in one bundle.
    fn send_projectile_motion(&self, motion: &CEntityVelocity, power: f64) {
        // Java observers run on the writer, so enqueuing cannot reenter the tracker.
        let viewers = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        let mut java_viewers = viewers
            .values()
            .filter_map(|viewer| viewer.player.client.java().map(|client| (viewer, client)))
            .peekable();
        if java_viewers.peek().is_none() || self.entity.get_entity().is_removed() {
            return;
        }
        let power = CProjectilePower::new(VarInt(self.entity_id), power, 0.0, 0.0);
        let (Ok(motion), Ok(power)) = (
            JavaClient::encode_packet(motion),
            JavaClient::encode_packet(&power),
        ) else {
            return;
        };
        for (viewer, client) in java_viewers {
            self.enqueue_java_pairing(client, viewer, motion.clone(), Some(power.clone()));
        }
    }

    fn enqueue_java_pairing(
        &self,
        client: &JavaClient,
        viewer: &Arc<TrackingViewer>,
        data: Bytes,
        power: Option<Bytes>,
    ) {
        let viewer = viewer.clone();
        let entity_id = self.entity_id;
        client.enqueue_entity_packets(
            data,
            power,
            move || !viewer.forgotten.load(Ordering::Acquire),
            move |extra| Self::filter_java_pairing_extra(entity_id, extra),
        );
    }

    pub(crate) fn send_explicit_bedrock_motion(
        &self,
        world: &World,
        velocity: Vector3<f64>,
        motion_epoch: u64,
    ) {
        let entity = self.entity.get_entity();
        let update = TrackingUpdate {
            entity,
            world,
            position: entity.pos.load(),
            tracking_position: self.entity.tracking_position(),
            teleport_epoch: motion_epoch,
            riding_revision: entity.riding_revision(),
        };
        self.send_bedrock_impulse(&update, velocity);
    }

    #[expect(
        clippy::needless_collect,
        reason = "Release viewer guards and sample every recipient before packet callbacks."
    )]
    fn send_bedrock_impulse(&self, update: &TrackingUpdate<'_>, velocity: Vector3<f64>) {
        let Some(boat) = self.entity.cast_any().downcast_ref::<BoatEntity>() else {
            return;
        };
        let sequence = {
            let Some(_guard) = update.lock_if_current() else {
                return;
            };
            if update.entity.velocity.load() != velocity {
                return;
            }
            self.bedrock_impulse_sequence
                .fetch_add(1, Relaxed)
                .wrapping_add(1)
        };
        let viewers: Vec<_> = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|viewer| viewer.player.client.bedrock().is_some())
            .cloned()
            .collect();
        let deliveries: Vec<_> = viewers
            .into_iter()
            .map(|viewer| {
                let recipient = &viewer.player;
                let impulse = BedrockImpulse {
                    sequence,
                    generation: viewer.generation,
                    motion_epoch: update.teleport_epoch,
                    rider_revision: recipient.get_entity().riding_revision(),
                    rider_teleport: recipient.teleport_id_count.load(Relaxed),
                    tick: boat.bedrock_motion_tick(recipient, update.teleport_epoch),
                    position: update.position,
                    velocity,
                };
                (viewer.player.clone(), impulse)
            })
            .collect();
        for (recipient, impulse) in deliveries {
            if !self.enqueue_bedrock_impulse(&recipient, update, boat, impulse) {
                let mut retries = self
                    .bedrock_impulse_retries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.bedrock_impulse_sequence.load(Relaxed) == sequence {
                    retries.insert(recipient.gameprofile.id, impulse);
                }
            }
        }
    }

    fn enqueue_bedrock_impulse(
        &self,
        recipient: &Arc<Player>,
        update: &TrackingUpdate<'_>,
        boat: &BoatEntity,
        impulse: BedrockImpulse,
    ) -> bool {
        let Some(client) = recipient.client.bedrock() else {
            return true;
        };
        let current = || {
            self.lock_viewer_generation_if_current(recipient, update, impulse.generation)
                .filter(|_| {
                    update.teleport_epoch == impulse.motion_epoch
                        && update.position == impulse.position
                        && self.bedrock_impulse_sequence.load(Relaxed) == impulse.sequence
                        && update.entity.velocity.load() == impulse.velocity
                        && recipient.get_entity().riding_revision() == impulse.rider_revision
                        && recipient.teleport_id_count.load(Relaxed) == impulse.rider_teleport
                        && boat.bedrock_motion_tick(recipient, impulse.motion_epoch) == impulse.tick
                })
        };
        if client.is_closed() || current().is_none() {
            return true;
        }
        let Ok(data) = client.serialize_packet(&CSetActorMotion {
            target_runtime_id: VarULong(self.entity_id as u64),
            motion: impulse.velocity.to_f32_lossy(),
            tick: impulse.tick.unwrap_or(VarULong(0)),
        }) else {
            return true;
        };
        client.try_enqueue_actor_movement(data, self.entity_id as u64, current)
            || client.is_closed()
            || current().is_none()
    }

    fn retry_bedrock_impulses(&self, update: &TrackingUpdate<'_>) {
        let Some(boat) = self.entity.cast_any().downcast_ref::<BoatEntity>() else {
            return;
        };
        let retries = {
            let mut retries = self
                .bedrock_impulse_retries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *retries)
        };
        for (id, impulse) in retries {
            let recipient = self
                .seen_by
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&id)
                .map(|viewer| viewer.player.clone());
            if let Some(recipient) = recipient
                && !self.enqueue_bedrock_impulse(&recipient, update, boat, impulse)
            {
                let mut pending = self
                    .bedrock_impulse_retries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if self.bedrock_impulse_sequence.load(Relaxed) == impulse.sequence {
                    pending.insert(id, impulse);
                }
            }
        }
    }

    fn send_bedrock_motion(&self, update: &TrackingUpdate<'_>, velocity: Vector3<f64>) -> bool {
        let boat = self.entity.cast_any().downcast_ref::<BoatEntity>();
        let predicts = |recipient: &Player| {
            boat.and_then(|boat| boat.bedrock_motion_tick(recipient, update.teleport_epoch))
                .is_some()
        };
        self.send_bedrock_update(
            |recipient| {
                (!predicts(recipient)).then(|| CSetActorMotion {
                    target_runtime_id: VarULong(self.entity_id as u64),
                    motion: velocity.to_f32_lossy(),
                    tick: VarULong(0),
                })
            },
            |recipient, _| update.entity.velocity.load() == velocity && !predicts(recipient),
            update,
        )
    }

    /// Java only -> Bedrock uses [`Self::send_bedrock_move`].
    fn send_move(
        &self,
        update: &TrackingUpdate<'_>,
        sync: MoveSync,
        yaw: u8,
        pitch: u8,
        on_ground: bool,
        repair: bool,
    ) -> bool {
        let id = VarInt(self.entity_id);
        let retry = move |tracker: &Self| tracker.retry_java_move(repair);
        match sync {
            MoveSync::Pos(delta) => {
                self.send_java_update(&CUpdateEntityPos::new(id, delta, on_ground), update, retry)
            }
            MoveSync::Rot => self.send_java_update(
                &CUpdateEntityRot::new(id, yaw, pitch, on_ground),
                update,
                retry,
            ),
            MoveSync::PosRot(delta) => self.send_java_update(
                &CUpdateEntityPosRot::new(id, delta, yaw, pitch, on_ground),
                update,
                retry,
            ),
            MoveSync::Absolute => {
                let entity = update.entity;
                let head_yaw = entity.head_yaw.load();
                let sent = self.send_java_update(
                    &CEntityPositionSync::new(
                        id,
                        update.tracking_position,
                        entity.velocity.load(),
                        entity.yaw.load(),
                        entity.pitch.load(),
                        head_yaw,
                        on_ground,
                    ),
                    update,
                    retry,
                );
                if sent && let Some(_motion_guard) = update.lock_if_current() {
                    entity
                        .last_sent_head_yaw
                        .store(pack_degrees(head_yaw), Relaxed);
                }
                sent
            }
        }
    }

    /// Bedrock -> every tick, only changed fields.
    fn send_bedrock_move(&self, update: &TrackingUpdate<'_>) {
        let entity = update.entity;
        let pos = self.entity.bedrock_pos();
        let yaw_offset = entity.bedrock_yaw_offset();
        let rot = [
            pack_degrees(entity.pitch.load()),
            pack_degrees(entity.yaw.load() + yaw_offset),
            pack_degrees(entity.head_yaw.load() + yaw_offset),
        ];
        let last_pos = self.bedrock_pos.load();
        let last_rot = self.bedrock_rot.load();

        let repair = self.bedrock_move_needs_repair.swap(false, Relaxed);
        let mut flags = 0;
        if !self.entity.is_passenger() {
            for (now, last, flag) in [
                (pos.x, last_pos.x, MOVE_ACTOR_DELTA_FLAG_HAS_X),
                (pos.y, last_pos.y, MOVE_ACTOR_DELTA_FLAG_HAS_Y),
                (pos.z, last_pos.z, MOVE_ACTOR_DELTA_FLAG_HAS_Z),
            ] {
                if repair || (now as f32).to_bits() != (last as f32).to_bits() {
                    flags |= flag;
                }
            }
        }
        for (i, flag) in [
            MOVE_ACTOR_DELTA_FLAG_HAS_PITCH,
            MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
            MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW,
        ]
        .into_iter()
        .enumerate()
        {
            if repair || rot[i] != last_rot[i] {
                flags |= flag;
            }
        }
        if flags == 0 {
            return;
        }

        if entity.on_ground.load(Relaxed) {
            flags |= MOVE_ACTOR_DELTA_FLAG_ON_GROUND;
        }
        let sent = self.send_bedrock_update(
            |_| {
                Some(CMoveActorDelta::new(
                    VarULong(self.entity_id as u64),
                    flags,
                    pos.x as f32,
                    pos.y as f32,
                    pos.z as f32,
                    rot[0],
                    rot[1],
                    rot[2],
                ))
            },
            |_, _| true,
            update,
        );
        if let Some(_motion_guard) = update.lock_if_current()
            && (!repair || sent)
        {
            if flags
                & (MOVE_ACTOR_DELTA_FLAG_HAS_X
                    | MOVE_ACTOR_DELTA_FLAG_HAS_Y
                    | MOVE_ACTOR_DELTA_FLAG_HAS_Z)
                != 0
            {
                self.bedrock_pos.store(pos);
            }
            self.bedrock_rot.store(rot);
        } else {
            // Earlier watchers can already have received this sample, even if the
            // actor returned to the cached position in a later observer callback.
            self.bedrock_move_needs_repair.store(true, Relaxed);
        }
    }

    fn collect_indirect_passengers(
        entity: &Arc<dyn EntityBase>,
        result: &mut Vec<Arc<dyn EntityBase>>,
    ) {
        if let Ok(passengers) = entity.get_entity().passengers.try_lock() {
            for passenger in passengers.iter() {
                result.push(passenger.clone());
                Self::collect_indirect_passengers(passenger, result);
            }
        }
    }

    #[must_use]
    pub fn get_effective_range(&self) -> u32 {
        let mut effective_range = self.tracking_range;
        let mut passengers = Vec::new();
        Self::collect_indirect_passengers(&self.entity, &mut passengers);
        for passenger in passengers {
            let passenger_range = passenger.get_entity().entity_type.client_tracking_range;
            if passenger_range > effective_range {
                effective_range = passenger_range;
            }
        }
        effective_range
    }

    fn broadcast_to_player(&self, player: &Player) -> bool {
        self.entity.get_player().is_none_or(|target_player| {
            player.gamemode.load() == GameMode::Spectator
                || target_player.gamemode.load() != GameMode::Spectator
        })
    }

    pub fn update_player(&self, player: &Arc<Player>, _world: &World) {
        if player.get_entity().entity_id == self.entity_id {
            return;
        }
        let entity_chunk = self.entity.get_entity().chunk_pos.load();
        if !player
            .watched_section
            .load()
            .is_within_distance(entity_chunk.x, entity_chunk.y)
        {
            self.remove_player(player);
            return;
        }
        let player_pos = player.get_entity().pos.load();
        let player_vd = get_view_distance(player).get() as i32;
        let entity_pos = self.entity.get_entity().pos.load();
        self.update_player_in_view(
            player,
            player_pos,
            player_vd,
            entity_chunk,
            entity_pos,
            self.get_effective_range(),
            true,
        );
    }

    #[expect(clippy::too_many_arguments)]
    fn update_player_in_view(
        &self,
        player: &Arc<Player>,
        player_pos: Vector3<f64>,
        player_vd: i32,
        entity_chunk: Vector2<i32>,
        entity_pos: Vector3<f64>,
        effective_range: u32,
        chunk_changed: bool,
    ) {
        if self.entity.get_entity().is_removed() {
            return;
        }
        let dx = player_pos.x - entity_pos.x;
        let dz = player_pos.z - entity_pos.z;
        let dist_sq = dx.mul_add(dx, dz * dz);

        let visible_range_blocks = f64::from((effective_range as i32).min(player_vd) * 16);
        let range_sq = visible_range_blocks * visible_range_blocks;

        if dist_sq <= range_sq && self.broadcast_to_player(player) {
            if !chunk_changed
                && self
                    .seen_by
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&player.gameprofile.id)
            {
                return;
            }
            // Vanilla `isChunkTracked`: never spawn before the chunk packet.
            if player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_chunk_ready(&entity_chunk)
            {
                if chunk_changed
                    && self
                        .seen_by
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains_key(&player.gameprofile.id)
                {
                    return;
                }
                self.add_pairing(player);
                return;
            }
        }
        self.remove_player(player);
    }

    pub fn update_players(&self, players: &[Arc<Player>], _world: &World) {
        if players.is_empty() {
            return;
        }
        let entity_chunk = self.entity.get_entity().chunk_pos.load();
        let mut lazy_state: Option<(Vector3<f64>, u32)> = None;
        for player in players {
            let player_entity = player.get_entity();
            if player_entity.entity_id == self.entity_id {
                continue;
            }
            if !player
                .watched_section
                .load()
                .is_within_distance(entity_chunk.x, entity_chunk.y)
            {
                self.remove_player(player);
                continue;
            }
            let (entity_pos, effective_range) = *lazy_state.get_or_insert_with(|| {
                (
                    self.entity.get_entity().pos.load(),
                    self.get_effective_range(),
                )
            });
            let player_pos = player_entity.pos.load();
            let player_vd = get_view_distance(player).get() as i32;
            self.update_player_in_view(
                player,
                player_pos,
                player_vd,
                entity_chunk,
                entity_pos,
                effective_range,
                true,
            );
        }
    }

    fn update_players_from_snapshots(
        &self,
        snapshots: &[PlayerViewSnapshot<'_>],
        chunk_changed: bool,
    ) {
        if snapshots.is_empty() {
            return;
        }
        let entity_chunk = self.entity.get_entity().chunk_pos.load();
        let mut lazy_state: Option<(Vector3<f64>, u32)> = None;
        for snap in snapshots {
            if snap.entity_id == self.entity_id {
                continue;
            }
            if !snap
                .watched
                .is_within_distance(entity_chunk.x, entity_chunk.y)
            {
                self.remove_player(snap.player);
                continue;
            }
            let (entity_pos, effective_range) = *lazy_state.get_or_insert_with(|| {
                (
                    self.entity.get_entity().pos.load(),
                    self.get_effective_range(),
                )
            });
            self.update_player_in_view(
                snap.player,
                snap.pos,
                snap.view_distance,
                entity_chunk,
                entity_pos,
                effective_range,
                chunk_changed,
            );
        }
    }

    pub(crate) fn lock_pairing_session(&self, session: ViewerSession) -> Option<impl Sized + '_> {
        let viewers = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!self.retired.load(Relaxed)
            && !self.entity.get_entity().is_removed()
            && viewers
                .get(&session.viewer)
                .is_some_and(|viewer| viewer.generation == session.generation))
        .then_some(viewers)
    }

    pub fn add_pairing(&self, player: &Arc<Player>) {
        if let Some(viewer) = self.insert_viewer(player) {
            self.send_pairing(&viewer);
        }
    }

    // A replacement may change the skin, name or metadata. Only the same
    // actor and runtime ID can back subsequent passenger links and seat data.
    fn bedrock_spawn_kind(&self, mut data: &[u8]) -> Option<i32> {
        use pumpkin_protocol::bedrock::client::{CAddActor, CAddItemActor, CAddPlayer};

        let kind = i32::try_from(VarUInt::read(&mut data).ok()?.0).ok()?;
        match kind {
            CAddActor::PACKET_ID | CAddItemActor::PACKET_ID => {
                if VarLong::read(&mut data).ok()?.0 != i64::from(self.entity_id) {
                    return None;
                }
            }
            CAddPlayer::PACKET_ID => {
                if Uuid::read(&mut data).ok()? != self.entity.get_player()?.gameprofile.id {
                    return None;
                }
                let name_len = VarUInt::read(&mut data).ok()?.0 as usize;
                data = data.get(name_len..)?;
            }
            _ => return None,
        }
        (VarULong::read(&mut data).ok()?.0 == self.entity_id as u64).then_some(kind)
    }

    #[allow(clippy::too_many_lines)]
    fn send_pairing(&self, viewer: &Arc<TrackingViewer>) {
        let session = viewer.session();
        let _pairing = EquipmentPairing {
            tracker: self,
            session,
        };
        let player = &viewer.player;
        let lock_if_current = || self.lock_current_viewer(viewer);
        let filter_stale = |extra: Bytes| (!self.is_bedrock_pairing_actor(&extra)).then_some(extra);
        let mut enqueue = |data: Bytes| match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Some(_guard) = lock_if_current() {
                    self.enqueue_java_pairing(client, viewer, data, None);
                }
            }
            ClientPlatform::Bedrock(client) => {
                if lock_if_current().is_some() {
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| lock_if_current(),
                        filter_stale,
                    );
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        };
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                // Queue the live spawn position before a later dismount correction.
                let _awaiting = self.entity.get_player().map(|rider| {
                    rider
                        .awaiting_teleport
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                });
                self.entity.send_java_spawn_packets(client, &mut enqueue);
            }
            ClientPlatform::Bedrock(client) => {
                let target_player = self.entity.get_player();
                let entries = &client.temporary_list_entries;
                let mut owner = None;
                let mut spawned = false;
                self.entity
                    .send_bedrock_spawn_packets(client, true, &mut |data| {
                        if let Some(kind) = self.bedrock_spawn_kind(&data) {
                            if lock_if_current().is_none() {
                                return;
                            }
                            let native = client.is_current_protocol();
                            client.try_enqueue_packet_data_projecting(
                                data,
                                lock_if_current,
                                |data, primary, guard| {
                                    if guard.is_some() {
                                        Some(data)
                                    } else if !primary && native {
                                        filter_stale(data)
                                    } else {
                                        None
                                    }
                                },
                                |data, primary, guard| {
                                    // The translated primary retains the typed spawn.
                                    // Opaque foreign extras cannot establish visibility.
                                    spawned |= guard.is_some()
                                        && (primary
                                            || (native
                                                && self.bedrock_spawn_kind(data) == Some(kind)));
                                },
                            );
                            return;
                        }
                        let Some(target) = target_player else {
                            return enqueue(data);
                        };
                        let uuid = target.gameprofile.id;
                        if Self::player_list_entry(&data, uuid, CPlayerList::ACTION_ADD) {
                            // Only an accepted ADD transfers cleanup to a newer pairing.
                            let mut pending = None;
                            if lock_if_current().is_some()
                                && client.try_enqueue_with_replacement(
                                    data,
                                    || {
                                        let viewer = lock_if_current()?;
                                        pending = Some(
                                            entries.lock().unwrap_or_else(PoisonError::into_inner),
                                        );
                                        Some(viewer)
                                    },
                                    |extra| {
                                        // Legacy player-list packet IDs belong to the translator.
                                        !client.is_current_protocol()
                                            || Self::player_list_entry(
                                                extra,
                                                uuid,
                                                CPlayerList::ACTION_ADD,
                                            )
                                    },
                                    |extra| {
                                        Self::without_list_entry(
                                            extra,
                                            uuid,
                                            CPlayerList::ACTION_ADD,
                                        )
                                        .and_then(filter_stale)
                                    },
                                )
                                && let Some(mut pending) = pending
                            {
                                let token = Arc::new(());
                                owner = Some(Arc::downgrade(&token));
                                pending.insert(uuid, token);
                            }
                        } else if Self::player_list_entry(&data, uuid, CPlayerList::ACTION_REMOVE) {
                            if let Some(token) = owner.as_ref() {
                                client.enqueue_list_cleanup(data, |protocol, extras| {
                                    self.validate_list_cleanup(
                                        viewer, target, token, entries, protocol, extras,
                                    )
                                });
                            }
                        } else {
                            enqueue(data);
                        }
                    });
                if let (Some(target), Some(token)) = (target_player, owner) {
                    let mut pending = entries.lock().unwrap_or_else(PoisonError::into_inner);
                    if token.strong_count() != 0 {
                        pending.remove(&target.gameprofile.id);
                    }
                }
                if !spawned {
                    // A callback may already have paired a new generation. Only
                    // release this failed reservation, without sending a despawn.
                    let _transition = self.lock_pairing_transitions();
                    if lock_if_current().is_some() {
                        self.forget_player(player);
                    }
                    return;
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
        // A spawn observer can mount another entity before this actor is queued.
        // Publish visibility under the same lock used to pin unseen passengers.
        let transition = self.lock_pairing_transitions();
        if lock_if_current().is_none() {
            return;
        }
        viewer.spawn_queued.store(true, Ordering::Release);
        drop(transition);
        if let Some(state) =
            Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
        {
            state.spawned = true;
        }

        if let Some(target_player) = self.entity.get_player() {
            let skin_parts = target_player.config.load().skin_parts;
            let target_entity = target_player.get_entity();
            let target_id = target_entity.entity_id;

            if let ClientPlatform::Java(client) = player.client.as_ref() {
                let version = CURRENT_MC_VERSION;
                let mut buf = Vec::new();
                for meta in [
                    Metadata::new(
                        pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
                        skin_parts,
                    ),
                    Metadata::new(
                        pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
                        skin_parts,
                    ),
                ] {
                    let _ = meta.write(&mut buf, &version);
                }
                buf.put_u8(255);
                let meta_packet = CSetEntityMetadata::new(target_id.into(), buf.into());
                if let Ok(packet_data) = client.serialize_packet(&meta_packet) {
                    enqueue(packet_data);
                }

                let head_yaw = target_entity.head_yaw.load();
                // TODO: use `pumpkin_util::math::pack_degrees`.
                let head_rot_packet = CHeadRot::new(
                    target_id.into(),
                    (head_yaw * 256.0 / 360.0).rem_euclid(256.0) as u8,
                );
                if let Ok(data) = client.serialize_packet(&head_rot_packet) {
                    enqueue(data);
                }
            }
        } else if self.entity.get_living_entity().is_some()
            && let ClientPlatform::Java(client) = player.client.as_ref()
        {
            let head_yaw = self.entity.get_entity().head_yaw.load();
            // TODO: use `pumpkin_util::math::pack_degrees`.
            let head_rot_packet = CHeadRot::new(
                self.entity_id.into(),
                (head_yaw * 256.0 / 360.0).rem_euclid(256.0) as u8,
            );
            if let Ok(data) = client.serialize_packet(&head_rot_packet) {
                enqueue(data);
            }
        }

        let vel = self.entity.get_entity().velocity.load();
        if vel.length_squared() > 1e-4 {
            match player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    let motion = CEntityVelocity::new(self.entity_id.into(), vel);
                    if let Ok(data) = client.serialize_packet(&motion) {
                        enqueue(data);
                    }
                }
                ClientPlatform::Bedrock(client) => {
                    let motion =
                        pumpkin_protocol::bedrock::client::set_actor_motion::CSetActorMotion {
                            target_runtime_id: (self.entity_id as u64).into(),
                            motion: vel.to_f32_lossy(),
                            tick: 0u64.into(),
                        };
                    if let Ok(data) = client.serialize_packet(&motion) {
                        enqueue(data);
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        if let Some(client) = player.client.java()
            && let Some(non_default) = self
                .entity
                .get_entity()
                .synched_data
                .get_non_default_values_for_version(&CURRENT_MC_VERSION)
        {
            let packet = CSetEntityMetadata::new(self.entity_id.into(), non_default);
            if let Ok(packet_data) = client.serialize_packet(&packet) {
                enqueue(packet_data);
            }
        }

        if let Some(living) = self.entity.get_living_entity() {
            self.send_pairing_equipment(living, player, session);
            self.send_pairing_effects(viewer, living);
        }

        self.send_pairing_passengers(viewer, false);
        self.send_pairing_passengers(viewer, true);
    }

    fn rider_role(mut ids: impl Iterator<Item = i32>, rider: i64) -> Option<u8> {
        ids.position(|id| i64::from(id) == rider)
            .map(|index| if index == 0 { 1 } else { 2 })
    }

    // A dismount only unlinks the departing rider. Reobserve one changed role,
    // after any independent extras from the stale attempt. Never retry cancellation.
    fn send_rider_role(role: u8, mut send: impl FnMut(u8) -> Option<(u8, bool)>) -> bool {
        if let Some((current, true)) = send(role)
            && current != role
        {
            return matches!(send(current), Some((latest, true)) if latest != current);
        }
        false
    }

    /// Keep the viewer sessions and seat list stable through enqueue after observers run.
    pub(crate) fn send_live_link<'a, T>(
        client: &crate::net::bedrock::BedrockClient,
        viewer: &TrackingViewer,
        vehicle: &Entity,
        packet: &pumpkin_protocol::bedrock::client::CSetActorLink,
        repair: Option<&PendingLink>,
        lock_current: impl Fn() -> Option<(T, MutexGuard<'a, Vec<Arc<dyn EntityBase>>>)>,
    ) {
        let rider = packet.link.rider_unique_id.0;
        let mut packet = pumpkin_protocol::bedrock::client::CSetActorLink {
            link: packet.link.clone(),
        };
        let mut revision = None;
        let stale = Self::send_rider_role(packet.link.link_type, |role| {
            packet.link.link_type = role;
            let data = client.serialize_packet(&packet).ok()?;
            let state = OnceCell::new();
            let queued = client.try_enqueue_packet_data_filtering(
                data,
                |primary| {
                    let (session, passengers) = lock_current()?;
                    let current = repair.map_or_else(
                        || {
                            // A rider that switched vehicles still needs an unlink.
                            let ids = passengers.iter().map(|p| p.get_entity().entity_id);
                            Some(Self::rider_role(ids, rider).unwrap_or(0))
                        },
                        // A remount can reuse both the rider ID and the seat.
                        |link| link.role(&passengers),
                    );
                    state.get_or_init(|| ((session, passengers), current, primary.is_some()));
                    (current == Some(role)).then_some(())
                },
                |extra| {
                    let Some((_guard, current, _)) = state.get() else {
                        // The viewer is no longer eligible for updates to any seat on this vehicle.
                        return (!Self::references_bedrock_actor(vehicle, &extra)).then_some(extra);
                    };
                    let update = BedrockUpdate::Link {
                        vehicle: i64::from(vehicle.entity_id),
                        rider,
                        replacement_role: *current,
                        keep_unlinks: false,
                    };
                    (!update.overlaps(vehicle.entity_id, &extra)).then_some(extra)
                },
            );
            let ((_session, passengers), current, accepted) = state.into_inner()?;
            let current = current?;
            if current != 0 && role != 0 && accepted {
                let ride = passengers
                    .iter()
                    .map(|p| p.get_entity())
                    .find(|p| i64::from(p.entity_id) == rider)?
                    .riding_revision();
                let mut last = viewer
                    .last_live_link
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if queued {
                    *last = Some((rider, ride, current));
                } else if current != role {
                    if *last == Some((rider, ride, current)) {
                        return None;
                    }
                    revision = Some(ride);
                }
            }
            // Only retry a changed seat, never turn an obsolete mount into an
            // unlink or vice versa. The nested transition publishes its own link.
            (role != 0 && current != 0).then_some((current, accepted))
        });
        if stale
            && let Some(revision) = revision
            && let Ok(rider) = i32::try_from(rider)
        {
            vehicle
                .world
                .load()
                .entity_tracker
                .pending_links
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(PendingLink {
                    viewer: viewer.player.entity_id(),
                    vehicle: vehicle.entity_id,
                    rider,
                    revision,
                });
        }
    }

    fn send_pairing_passengers(&self, viewer: &Arc<TrackingViewer>, rider_side: bool) {
        let bedrock = viewer.player.client.bedrock().is_some();
        let paired_rider = rider_side.then_some(self.entity_id);
        let mut prior_viewers = None;
        let mut prior_carrier = None;
        let mut retried_change = false;
        loop {
            let vehicle = if rider_side {
                let vehicle = match self.entity.get_entity().vehicle.try_lock() {
                    Ok(vehicle) => vehicle,
                    Err(std::sync::TryLockError::WouldBlock) => break,
                    Err(std::sync::TryLockError::Poisoned(_)) => return,
                };
                let Some(vehicle) = vehicle.as_ref().and_then(Weak::upgrade) else {
                    return;
                };
                Some(vehicle)
            } else {
                None
            };
            let carrier = vehicle
                .as_deref()
                .unwrap_or(self.entity.as_ref())
                .get_entity();
            if prior_carrier.replace(carrier.entity_id) != Some(carrier.entity_id) {
                prior_viewers = None;
            }
            let outcome = Cell::new(PassengerSnapshot::Finished);
            let viewers = self.send_passenger_projection(
                carrier,
                viewer,
                paired_rider,
                None,
                prior_viewers.as_deref(),
                &outcome,
            );
            match outcome.get() {
                PassengerSnapshot::Changed if bedrock && !retried_change => {
                    retried_change = true;
                }
                PassengerSnapshot::Busy | PassengerSnapshot::Changed => break,
                PassengerSnapshot::Finished => {
                    let Some(viewers) = viewers else {
                        // Restoration would block on a busy snapshot. Leave the UUID
                        // unclaimed until the retry, then release the viewer guard
                        // before restoring because mount callbacks can unpair it.
                        if !rider_side && self.lock_current_viewer(viewer).is_some() {
                            viewer.player.try_restore_vehicle(&self.entity);
                        }
                        return;
                    };
                    prior_viewers = Some(viewers);
                }
            }
        }
        self.defer_pairing_passengers(viewer, rider_side);
    }

    fn defer_pairing_passengers(&self, viewer: &Arc<TrackingViewer>, rider_side: bool) {
        if let Some(_pairing) = self.lock_current_viewer(viewer) {
            self.passenger_retries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    (viewer.player.gameprofile.id, rider_side),
                    PassengerPairingRetry {
                        viewer: Arc::downgrade(viewer),
                        rider_side,
                    },
                );
            self.passenger_retry_pending.store(true, Relaxed);
        }
    }

    fn flush_pairing_passengers(&self) {
        if !self.passenger_retry_pending.swap(false, Relaxed) {
            return;
        }
        let pending = std::mem::take(
            &mut *self
                .passenger_retries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for retry in pending.into_values() {
            if let Some(viewer) = retry.viewer.upgrade() {
                self.send_pairing_passengers(&viewer, retry.rider_side);
            }
        }
    }

    pub(crate) fn broadcast_passenger_update(
        self: &Arc<Self>,
        direct: Option<&Player>,
        ids: &[VarInt],
        links: &[Option<CSetActorLink>],
        owns_unlink: bool,
    ) {
        let carrier = self.entity.get_entity();
        let mut viewers = self.tracking_viewers();
        // Queue the rider's own update before observers and the exit teleport.
        // A rider can still know the vehicle while changing watched chunks.
        let direct_index = direct.and_then(|player| {
            viewers
                .iter()
                .position(|viewer| std::ptr::eq(player, viewer.player.as_ref()))
        });
        if let Some(index) = direct_index {
            viewers.swap(0, index);
        }
        // An unlink listener can board another vehicle before the old link
        // reaches even the first viewer. Finish the unlink for all viewers
        // before publishing any nested changes for that rider.
        let direct = direct_index.is_some();
        let Some(first) = links.iter().flatten().next() else {
            return self.publish_passenger_update(viewers, direct, ids, links);
        };
        let world = carrier.world.load_full();
        let pending = &world.entity_tracker.pending_unlinks;
        let rider = first.link.rider_unique_id.0;
        if !owns_unlink && let Some(mut queue) = pending.get_mut(&rider) {
            let tracker = Arc::downgrade(self);
            let ids = ids.to_vec();
            let links: Vec<_> = links
                .iter()
                .map(|link| {
                    link.as_ref().map(|packet| CSetActorLink {
                        link: packet.link.clone(),
                    })
                })
                .collect();
            queue.push_back(Box::new(move || {
                if let Some(tracker) = tracker.upgrade() {
                    tracker.publish_passenger_update(viewers, direct, &ids, &links);
                }
            }));
            return;
        }
        self.publish_passenger_update(viewers, direct, ids, links);
    }

    fn publish_passenger_update(
        self: &Arc<Self>,
        viewers: Vec<Arc<TrackingViewer>>,
        direct: bool,
        ids: &[VarInt],
        links: &[Option<CSetActorLink>],
    ) {
        let carrier = self.entity.get_entity();
        // A promotion or displaced driver belongs to a different rider.
        // Its previous unlink may still be in progress on another carrier.
        let world = carrier.world.load_full();
        let links = if let [_, Some(role)] = links
            && let Some(mut queue) = world
                .entity_tracker
                .pending_unlinks
                .get_mut(&role.link.rider_unique_id.0)
        {
            let tracker = Arc::downgrade(self);
            let ids = ids.to_vec();
            let role = CSetActorLink {
                link: role.link.clone(),
            };
            let recipients = viewers
                .iter()
                .filter(|v| v.player.client.bedrock().is_some())
                .cloned()
                .collect();
            let direct = direct
                && viewers
                    .first()
                    .is_some_and(|v| v.player.client.bedrock().is_some());
            queue.push_back(Box::new(move || {
                if let Some(tracker) = tracker.upgrade() {
                    tracker.publish_passenger_update(recipients, direct, &ids, &[Some(role)]);
                }
            }));
            &links[..1]
        } else {
            links
        };
        let chunk = carrier.chunk_pos.load();
        for (index, viewer) in viewers.into_iter().enumerate() {
            if !viewer.spawn_queued.load(Ordering::Acquire) {
                continue;
            }
            let is_rider = index == 0 && direct;
            if carrier.is_removed() {
                // Other observers clear the link with the entity removal packet.
                if is_rider {
                    self.send_final_unlink(&viewer, ids, links);
                }
                return;
            }
            if !is_rider
                && !viewer
                    .player
                    .watched_section
                    .load()
                    .is_within_distance(chunk.x, chunk.y)
            {
                continue;
            }
            let mut prior = None;
            while let Some(viewers) = self.send_passenger_projection(
                carrier,
                &viewer,
                None,
                Some(PassengerUpdate { ids, links }),
                prior.as_deref(),
                &Cell::new(PassengerSnapshot::Finished),
            ) {
                prior = Some(viewers);
            }
        }
    }

    // World removal ejects passengers before retiring the tracker. Clear only
    // this rider's attachment, even if other riders have yet to be ejected.
    fn send_final_unlink(
        &self,
        viewer: &Arc<TrackingViewer>,
        ids: &[VarInt],
        links: &[Option<CSetActorLink>],
    ) {
        let rider = viewer.player.entity_id();
        let Some(unlink) = links.iter().flatten().find(|packet| {
            packet.link.link_type == 0 && packet.link.rider_unique_id.0 == i64::from(rider)
        }) else {
            return;
        };
        let carrier = self.entity.get_entity();
        let queued = viewer.clone();
        carrier.send_passenger_update_to_if(
            &carrier.world.load(),
            viewer,
            ids,
            &[],
            std::iter::once(unlink),
            |_, _| {
                let passengers = carrier
                    .passengers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                Some((self.lock_registered_viewer(viewer)?, passengers))
            },
            move || !queued.forgotten.load(Ordering::Acquire),
        );
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Both editions share the visible projection and callback snapshot."
    )]
    fn send_passenger_projection(
        &self,
        carrier: &Entity,
        viewer: &Arc<TrackingViewer>,
        paired_rider: Option<i32>,
        update: Option<PassengerUpdate<'_>>,
        prior_viewers: Option<&[(Arc<Self>, ViewerSession)]>,
        outcome: &Cell<PassengerSnapshot>,
    ) -> Option<Vec<(Arc<Self>, ViewerSession)>> {
        drop(self.lock_current_viewer(viewer)?);
        let player = &viewer.player;
        if carrier.is_removed() {
            if paired_rider.is_some() {
                outcome.set(self.pairing_carrier_status(carrier));
            }
            return None;
        }
        // Pairing can run inside a passenger callback and must defer on contention.
        // Live changes also carry one-shot unlinks. Take their snapshot before
        // viewer locks so waiting cannot block a pairing or hold up a callback.
        let lock_passengers = || {
            if update.is_some() {
                Some(
                    carrier
                        .passengers
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                )
            } else {
                Self::try_lock_passenger_snapshot(carrier, outcome)
            }
        };
        let passengers = lock_passengers()?.clone();
        let ids: Vec<VarInt> = passengers
            .iter()
            .map(|p| VarInt(p.get_entity().entity_id))
            .collect();
        if (update.is_none() && ids.is_empty())
            || paired_rider.is_some_and(|rider_id| !ids.contains(&VarInt(rider_id)))
        {
            if paired_rider.is_some() {
                outcome.set(self.pairing_carrier_status(carrier));
            }
            return None;
        }
        let world = carrier.world.load();
        let mut counterpart_viewers = Vec::new();
        let mut java_viewers = Vec::new();
        let check_reset = update.is_some() && player.client.java().is_some();
        if check_reset {
            java_viewers.push(viewer.clone());
        }
        let mut visible = |id| {
            if id == self.entity_id || id == player.entity_id() {
                return true;
            }
            let Some(tracked) = world.entity_tracker.get_tracked_entity(id) else {
                return false;
            };
            let Some(counterpart) = tracked.tracking_viewer(player) else {
                return false;
            };
            counterpart_viewers.push((tracked, counterpart.session()));
            if check_reset {
                java_viewers.push(counterpart);
            }
            true
        };
        if !visible(carrier.entity_id) {
            return None;
        }
        let mut unseen = Vec::new();
        let mut visible_ids = Vec::new();
        for (passenger, id) in passengers.iter().zip(&ids) {
            if visible(id.0) {
                visible_ids.push(*id);
            } else {
                unseen.push(passenger.get_entity());
            }
        }
        unseen.sort_unstable_by_key(|entity| entity.entity_id);
        unseen.dedup_by_key(|entity| entity.entity_id);
        // The departing rider is absent from the new list, but an unlink still
        // needs both endpoints to belong to the same viewer sessions.
        let unlink = update
            .filter(|_| player.client.bedrock().is_some())
            .and_then(|update| {
                update
                    .links
                    .iter()
                    .flatten()
                    .find(|link| link.link.link_type == 0)
            })
            .and_then(|link| i32::try_from(link.link.rider_unique_id.0).ok())
            .filter(|id| !ids.contains(&VarInt(*id)) && visible(*id));
        if update.is_none() && visible_ids.is_empty() {
            return None;
        }
        // The new carrier can spawn with the rider already attached inside
        // the previous carrier's unlink listener. Retry its initial projection
        // after that unlink instead of sending the new seat and link first.
        if update.is_none()
            && player.client.bedrock().is_some()
            && visible_ids.iter().any(|id| {
                paired_rider.is_none_or(|rider| rider == id.0)
                    && world
                        .entity_tracker
                        .pending_unlinks
                        .contains_key(&i64::from(id.0))
            })
        {
            outcome.set(PassengerSnapshot::Busy);
            return None;
        }

        // Only retry a strictly smaller set of the original tracker generations.
        // A newly paired rider already publishes a newer projection.
        if prior_viewers
            .is_some_and(|prior| !Self::passenger_viewers_shrank(prior, &counterpart_viewers))
        {
            return None;
        }
        let mut endpoints: Vec<_> = counterpart_viewers
            .iter()
            .map(|(tracked, session)| (tracked.as_ref(), *session))
            .chain(std::iter::once((self, viewer.session())))
            .collect();
        // Pairing snapshots can share a carrier or riders on different tracking threads.
        endpoints.sort_unstable_by_key(|(tracked, _)| tracked.entity_id);
        endpoints.dedup_by_key(|(tracked, _)| tracked.entity_id);
        let visibility_shrank = Cell::new(false);
        let lock_current = |link_rider: Option<i32>, lock_rider: bool| {
            let current = lock_passengers()?;
            let unseen = if link_rider.is_none() {
                Some(Self::lock_unseen_passengers(&world, player, &unseen)?)
            } else {
                None
            };
            let viewers = self.lock_passenger_viewers(
                &world,
                player,
                carrier.entity_id,
                &endpoints,
                link_rider,
                &visibility_shrank,
            )?;
            let rider_vehicle = if lock_rider && paired_rider.is_some() {
                Some(self.lock_pairing_rider_vehicle(carrier, outcome)?)
            } else {
                None
            };
            if carrier.is_removed()
                || !std::ptr::eq(player.world().as_ref(), world.as_ref())
                || !std::ptr::eq(carrier.world.load().as_ref(), world.as_ref())
            {
                return None;
            }
            // Each Bedrock link validates the rider's current role independently.
            if link_rider.is_none()
                && !current
                    .iter()
                    .map(|rider| VarInt(rider.get_entity().entity_id))
                    .eq(ids.iter().copied())
            {
                outcome.set(PassengerSnapshot::Changed);
                return None;
            }
            Some(((unseen, viewers, rider_vehicle), current))
        };
        if let Some(update) = update {
            let links = update.links.iter().flatten().filter(|link| {
                i32::try_from(link.link.rider_unique_id.0).is_ok_and(|id| {
                    if link.link.link_type == 0 {
                        unlink == Some(id)
                    } else {
                        // A queued promotion owns the new role when the previous unlink drains.
                        visible_ids.contains(&VarInt(id))
                            && Self::rider_role(ids.iter().map(|id| id.0), i64::from(id))
                                == Some(link.link.link_type)
                    }
                })
            });
            carrier.send_passenger_update_to_if(
                &world,
                viewer,
                update.ids,
                &visible_ids,
                links,
                lock_current,
                move || {
                    java_viewers
                        .iter()
                        .all(|viewer| !viewer.forgotten.load(Ordering::Acquire))
                },
            );
        } else {
            match player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    let packet = CSetPassengers::new(VarInt(carrier.entity_id), &visible_ids);
                    if let Ok(data) = client.serialize_packet(&packet)
                        && let Some(_snapshot) = lock_current(None, true)
                    {
                        self.enqueue_java_pairing(client, viewer, data, None);
                    }
                }
                ClientPlatform::Bedrock(client) => {
                    carrier.send_bedrock_boat_seats(&world, player, &visible_ids, &lock_current);
                    for (index, &VarInt(id)) in ids.iter().enumerate() {
                        if visible_ids.contains(&VarInt(id))
                            && paired_rider.is_none_or(|rider| id == rider)
                        {
                            let link = carrier.bedrock_passenger_link(
                                id,
                                if index == 0 { 1 } else { 2 },
                                false,
                            );
                            self.send_pairing_link(client, link, || lock_current(Some(id), true));
                        }
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }
        // A despawn has no paired publication to repair the surviving Java riders.
        visibility_shrank.get().then_some(counterpart_viewers)
    }

    fn send_pairing_link<'a, T>(
        &self,
        client: &crate::net::bedrock::BedrockClient,
        mut packet: pumpkin_protocol::bedrock::client::CSetActorLink,
        lock_current: impl Fn() -> Option<(T, MutexGuard<'a, Vec<Arc<dyn EntityBase>>>)>,
    ) {
        let rider = packet.link.rider_unique_id.0;
        Self::send_rider_role(packet.link.link_type, |role| {
            packet.link.link_type = role;
            let data = client.serialize_packet(&packet).ok()?;
            let mut observed = None;
            let current = OnceCell::new();
            client.try_enqueue_packet_data_filtering(
                data,
                |primary| {
                    let (guard, passengers) = lock_current()?;
                    let accepted = primary.is_some();
                    let ids = passengers.iter().map(|p| p.get_entity().entity_id);
                    observed = Self::rider_role(ids, rider).map(|current| (current, accepted));
                    let stale = observed
                        .is_none_or(|(current, _)| current != role)
                        .then(|| BedrockUpdate::Link {
                            vehicle: packet.link.ridden_unique_id.0,
                            rider,
                            keep_unlinks: true,
                            replacement_role: observed
                                .and_then(|(current, accepted)| (!accepted).then_some(current)),
                        });
                    current.get_or_init(|| (guard, passengers, stale));
                    stale.is_none().then_some(())
                },
                |extra| {
                    let stale = if let Some((_, _, Some(update))) = current.get() {
                        update.overlaps(self.entity_id, &extra)
                    } else {
                        self.is_bedrock_pairing_actor(&extra)
                    };
                    (!stale).then_some(extra)
                },
            );
            observed
        });
    }

    fn pairing_carrier_status(&self, carrier: &Entity) -> PassengerSnapshot {
        match self.entity.get_entity().vehicle.try_lock() {
            Ok(vehicle)
                if vehicle
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .is_some_and(|vehicle| !std::ptr::eq(carrier, vehicle.get_entity())) =>
            {
                PassengerSnapshot::Changed
            }
            Err(std::sync::TryLockError::WouldBlock) => PassengerSnapshot::Busy,
            _ => PassengerSnapshot::Finished,
        }
    }

    fn lock_pairing_rider_vehicle(
        &self,
        carrier: &Entity,
        outcome: &Cell<PassengerSnapshot>,
    ) -> Option<impl Sized + '_> {
        // Dismount locks the carrier's passenger list before the rider's vehicle.
        let vehicle = match self.entity.get_entity().vehicle.try_lock() {
            Ok(vehicle) => vehicle,
            Err(std::sync::TryLockError::WouldBlock) => {
                outcome.set(PassengerSnapshot::Busy);
                return None;
            }
            Err(std::sync::TryLockError::Poisoned(_)) => return None,
        };
        if !vehicle
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|vehicle| std::ptr::eq(carrier, vehicle.get_entity()))
        {
            outcome.set(PassengerSnapshot::Changed);
            return None;
        }
        Some(vehicle)
    }

    fn try_lock_passenger_snapshot<'a>(
        carrier: &'a Entity,
        outcome: &Cell<PassengerSnapshot>,
    ) -> Option<MutexGuard<'a, Vec<Arc<dyn EntityBase>>>> {
        match carrier.passengers.try_lock() {
            Ok(passengers) => Some(passengers),
            Err(std::sync::TryLockError::WouldBlock) => {
                outcome.set(PassengerSnapshot::Busy);
                None
            }
            Err(std::sync::TryLockError::Poisoned(_)) => None,
        }
    }

    fn passenger_viewers_shrank(
        prior_viewers: &[(Arc<Self>, ViewerSession)],
        current_viewers: &[(Arc<Self>, ViewerSession)],
    ) -> bool {
        current_viewers.len() < prior_viewers.len()
            && current_viewers.iter().all(|(tracked, session)| {
                prior_viewers
                    .iter()
                    .any(|(prior, generation)| Arc::ptr_eq(tracked, prior) && session == generation)
            })
    }

    fn lock_passenger_viewers<'a>(
        &self,
        world: &World,
        player: &Player,
        carrier_id: i32,
        endpoints: &[(&'a Self, ViewerSession)],
        link_rider: Option<i32>,
        visibility_shrank: &Cell<bool>,
    ) -> Option<Vec<impl Sized + 'a + use<'a>>> {
        let mut shrank = false;
        let mut viewers = Vec::with_capacity(endpoints.len());
        for &(tracked, session) in endpoints {
            let id = tracked.entity_id;
            let required = id == self.entity_id || id == carrier_id;
            if link_rider.is_some_and(|rider| id != rider && !required) {
                continue;
            }
            if let Some(viewing) = tracked.lock_pairing_session(session) {
                viewers.push(viewing);
            } else if required
                || link_rider.is_some()
                || world
                    .entity_tracker
                    .get_tracked_entity(id)
                    .is_some_and(|current| current.viewer_session(player).is_some())
            {
                return None;
            } else {
                shrank = true;
            }
        }
        visibility_shrank.set(shrank);
        (!shrank).then_some(viewers)
    }

    fn lock_unseen_passengers<'a>(
        world: &World,
        player: &Player,
        unseen: &[&'a Entity],
    ) -> Option<Vec<std::sync::MutexGuard<'a, ()>>> {
        // Pin absence across enqueue as well as the generations already visible.
        let transitions = unseen
            .iter()
            .map(|entity| {
                entity
                    .tracking_pairing_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        unseen
            .iter()
            .all(|entity| {
                world
                    .entity_tracker
                    .get_tracked_entity(entity.entity_id)
                    .is_none_or(|tracked| tracked.viewer_session(player).is_none())
            })
            .then_some(transitions)
    }

    fn viewer_session(&self, player: &Player) -> Option<ViewerSession> {
        self.tracking_viewer(player).map(|viewer| viewer.session())
    }

    fn tracking_viewer(&self, player: &Player) -> Option<Arc<TrackingViewer>> {
        let viewer = player.gameprofile.id;
        let viewers = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tracked = viewers.get(&viewer)?;
        (!self.retired.load(Relaxed)
            && !self.entity.get_entity().is_removed()
            && tracked.spawn_queued.load(Ordering::Acquire)
            && std::ptr::eq(tracked.player.as_ref(), player))
        .then(|| tracked.clone())
    }

    fn validate_list_cleanup<'a>(
        &'a self,
        viewer: &'a Arc<TrackingViewer>,
        target: &'a Player,
        owner: &std::sync::Weak<()>,
        entries: &'a crate::net::bedrock::TemporaryListEntries,
        current_protocol: bool,
        extras: &mut Vec<Bytes>,
    ) -> (bool, impl Sized + use<'a>) {
        let tracking = self.lock_current_viewer(viewer);
        let visibility = target
            .tab_list_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entries = entries.lock().unwrap_or_else(PoisonError::into_inner);
        let remove = !target.tab_list_listed.load(Relaxed) && owner.strong_count() != 0;
        // A temporary list entry can outlive tracking, but its actor extras cannot.
        if current_protocol {
            extras.retain_mut(|extra| {
                if tracking.is_none() && self.is_bedrock_pairing_actor(extra) {
                    return false;
                }
                if !remove {
                    let Some(filtered) = Self::without_list_entry(
                        std::mem::take(extra),
                        target.gameprofile.id,
                        CPlayerList::ACTION_REMOVE,
                    ) else {
                        return false;
                    };
                    *extra = filtered;
                }
                true
            });
        } else if !remove || tracking.is_none() {
            extras.clear();
        }
        (remove, (tracking, visibility, entries))
    }

    fn player_list_entries(mut payload: &[u8]) -> Option<impl Iterator<Item = (u8, Uuid, &[u8])>> {
        if VarUInt::read(&mut payload).ok()?.0 as i32 != CPlayerList::PACKET_ID {
            return None;
        }
        let count = VarUInt::read(&mut payload).ok()?.0;
        Some((0..count).map_while(move |_| {
            let start = payload;
            let (action, uuid) = CPlayerList::read_entry_key(&mut payload)?;
            Some((action, uuid, &start[..start.len() - payload.len()]))
        }))
    }

    fn player_list_entry(payload: &[u8], uuid: Uuid, action: u8) -> bool {
        Self::player_list_entries(payload)
            .is_some_and(|mut entries| entries.any(|(kind, id, _)| kind == action && id == uuid))
    }

    pub(in crate::world) fn without_list_entry(
        data: Bytes,
        uuid: Uuid,
        action: u8,
    ) -> Option<Bytes> {
        if !Self::player_list_entry(&data, uuid, action) {
            return Some(data);
        }
        let mut kept = Vec::new();
        let mut count = 0;
        for (kind, id, entry) in Self::player_list_entries(&data)? {
            if kind != action || id != uuid {
                kept.extend_from_slice(entry);
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let mut packet = Vec::new();
        VarUInt(CPlayerList::PACKET_ID as u32)
            .write(&mut packet)
            .ok()?;
        VarUInt(count).write(&mut packet).ok()?;
        packet.extend(kept);
        Some(packet.into())
    }

    fn enqueue_bedrock_update<T>(
        &self,
        viewer: &Arc<TrackingViewer>,
        client: &crate::net::bedrock::BedrockClient,
        data: Bytes,
        state: &Mutex<T>,
        stale_update: impl FnOnce(&T, Option<&mut Bytes>) -> Option<BedrockUpdate>,
    ) {
        if self.lock_current_viewer(viewer).is_none() {
            return;
        }
        // A state owner can broadcast to viewers. Wait for it outside the viewer lock.
        let current = OnceCell::new();
        client.try_enqueue_packet_data_filtering(
            data,
            |primary| loop {
                let viewer_guard = self.lock_current_viewer(viewer)?;
                let state_guard = match state.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(err)) => err.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        drop(viewer_guard);
                        drop(state.lock().unwrap_or_else(PoisonError::into_inner));
                        continue;
                    }
                };
                let stale = stale_update(&state_guard, primary);
                // Keep both guards through filtering and enqueue of replacement packets.
                current.get_or_init(|| (viewer_guard, state_guard, stale));
                return stale.is_none().then_some(());
            },
            |extra| {
                let stale = if let Some((_, _, Some(update))) = current.get() {
                    update.overlaps(self.entity_id, &extra)
                } else {
                    self.is_bedrock_pairing_actor(&extra)
                };
                (!stale).then_some(extra)
            },
        );
    }

    fn defer_pairing_effects(&self, viewer: &Arc<TrackingViewer>) {
        if let Some(_current) = self.lock_current_viewer(viewer) {
            self.effect_retries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(viewer.player.gameprofile.id, Arc::downgrade(viewer));
            self.effect_retry_pending.store(true, Relaxed);
        }
    }

    fn flush_pairing_effects(&self) {
        if !self.effect_retry_pending.swap(false, Relaxed) {
            return;
        }
        let pending = std::mem::take(
            &mut *self
                .effect_retries
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if let Some(living) = self.entity.get_living_entity() {
            for viewer in pending.into_values().filter_map(|weak| weak.upgrade()) {
                self.send_pairing_effects(&viewer, living);
            }
        }
    }

    fn send_pairing_effects(&self, viewer: &Arc<TrackingViewer>, living: &LivingEntity) {
        match viewer.player.client.as_ref() {
            ClientPlatform::Java(client) => {
                let Ok(effects) = living.active_effects.try_lock() else {
                    self.defer_pairing_effects(viewer);
                    return;
                };
                let Some(_current) = self.lock_current_viewer(viewer) else {
                    return;
                };
                for effect in effects.values() {
                    let (packet, _) = crate::entity::effect::effect_update_packets(
                        self.entity_id,
                        effect,
                        false,
                        pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD,
                    );
                    if let Ok(data) = client.serialize_packet(&packet) {
                        self.enqueue_java_pairing(client, viewer, data, None);
                    }
                }
            }
            ClientPlatform::Bedrock(client) => self.send_bedrock_effects(viewer, client, living),
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn send_bedrock_effects(
        &self,
        viewer: &Arc<TrackingViewer>,
        client: &crate::net::bedrock::BedrockClient,
        living: &crate::entity::living::LivingEntity,
    ) {
        use pumpkin_protocol::bedrock::client::CMobEffect;
        let Some(effects) = living.bedrock_pairing_effects() else {
            self.defer_pairing_effects(viewer);
            return;
        };
        for (effect, identity) in effects {
            let (_, packet) = crate::entity::effect::effect_update_packets(
                self.entity_id,
                &effect,
                false,
                CMobEffect::EVENT_ADD,
            );
            if let Ok(data) = client.serialize_packet(&packet) {
                self.enqueue_bedrock_update(
                    viewer,
                    client,
                    data,
                    &living.active_effects,
                    |active, primary| {
                        let stale = Some(BedrockUpdate::Effect(packet.effect_id.0));
                        let Some(current) = active.get(effect.effect_type) else {
                            return stale;
                        };
                        if identity.strong_count() == 0 {
                            return stale;
                        }
                        // Ordinary ticking preserves identity but shortens the remaining duration.
                        if current.duration != effect.duration
                            && client.is_current_protocol()
                            && let Some(data) = primary
                        {
                            let mut refreshed = packet;
                            refreshed.effect_duration_ticks = VarInt(current.duration);
                            let Ok(bytes) = client.serialize_packet(&refreshed) else {
                                return stale;
                            };
                            *data = bytes;
                        }
                        None
                    },
                );
            }
        }
    }

    fn java_pairing_actor(mut payload: &[u8]) -> Option<i32> {
        use pumpkin_protocol::java::client::play::{
            CRemoveMobEffect, CSpawnEntity, CTeleportEntity, CUpdateMobEffect,
        };

        let id = payload.get_var_int().ok()?.0;
        if [
            CSpawnEntity::to_id(CURRENT_MC_VERSION),
            CUpdateEntityPos::to_id(CURRENT_MC_VERSION),
            CUpdateEntityPosRot::to_id(CURRENT_MC_VERSION),
            CUpdateEntityRot::to_id(CURRENT_MC_VERSION),
            CEntityPositionSync::to_id(CURRENT_MC_VERSION),
            CTeleportEntity::to_id(CURRENT_MC_VERSION),
            CMoveMinecartAlongTrack::to_id(CURRENT_MC_VERSION),
            CSetEntityMetadata::to_id(CURRENT_MC_VERSION),
            CHeadRot::to_id(CURRENT_MC_VERSION),
            CEntityVelocity::to_id(CURRENT_MC_VERSION),
            CProjectilePower::to_id(CURRENT_MC_VERSION),
            CUpdateMobEffect::to_id(CURRENT_MC_VERSION),
            CRemoveMobEffect::to_id(CURRENT_MC_VERSION),
            CSetEquipment::to_id(CURRENT_MC_VERSION),
        ]
        .contains(&id)
        {
            Some(payload.get_var_int().ok()?.0)
        } else {
            None
        }
    }

    fn java_link_update_overlaps(entity_id: i32, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::{ServerPacket, java::client::play::CSetEntityLink};

        let Ok(packet_id) = payload.get_var_int() else {
            return false;
        };
        if packet_id.0 == CSetEntityLink::to_id(CURRENT_MC_VERSION) {
            return CSetEntityLink::read(&mut payload, &CURRENT_MC_VERSION).is_ok_and(|link| {
                link.holding_entity_id == entity_id || link.attached_entity_id == entity_id
            });
        }
        if packet_id.0 != CSetPassengers::to_id(CURRENT_MC_VERSION) {
            return false;
        }
        if payload.get_var_int().is_ok_and(|id| id.0 == entity_id) {
            return true;
        }
        payload.get_var_int().is_ok_and(|count| {
            (0..count.0)
                .map_while(|_| payload.get_var_int().ok())
                .any(|id| id.0 == entity_id)
        })
    }

    fn filter_java_pairing_extra(entity_id: i32, data: Bytes) -> Option<Bytes> {
        (Self::java_pairing_actor(&data) != Some(entity_id)
            && !Self::java_link_update_overlaps(entity_id, &data))
        .then_some(data)
        .and_then(|data| Self::without_java_removal(data, entity_id))
    }

    fn without_java_removal(data: Bytes, entity_id: i32) -> Option<Bytes> {
        let mut payload = data.as_ref();
        if !payload
            .get_var_int()
            .is_ok_and(|id| id.0 == CRemoveEntities::to_id(CURRENT_MC_VERSION))
        {
            return Some(data);
        }
        let count = payload.get_var_int().ok()?.0;
        let mut ids = Vec::new();
        for _ in 0..count {
            let id = payload.get_var_int().ok()?;
            if id.0 != entity_id {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            None
        } else if ids.len() == count as usize {
            Some(data)
        } else {
            JavaClient::encode_packet(&CRemoveEntities::new(&ids)).ok()
        }
    }

    fn is_bedrock_pairing_actor(&self, payload: &[u8]) -> bool {
        Self::references_bedrock_actor(self.entity.get_entity(), payload)
    }

    fn references_bedrock_actor(entity: &Entity, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::bedrock::client::{
            CAddActor, CAddItemActor, CAddPlayer, CMobEffect,
            mob_armor_equipment::CMobArmorEquipment, mob_equipment::CMobEquipment,
        };
        let Ok(id) = VarUInt::read(&mut payload) else {
            return false;
        };
        let id = id.0 as i32;
        if id == pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID {
            let actor = i64::from(entity.entity_id);
            return (0..2).any(|_| VarLong::read(&mut payload).is_ok_and(|id| id.0 == actor));
        }
        if id == CRemoveActor::PACKET_ID {
            return VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(entity.entity_id));
        }
        if id == CAddPlayer::PACKET_ID {
            return entity.entity_type == &EntityType::PLAYER
                && Uuid::read(&mut payload).is_ok_and(|uuid| uuid == entity.entity_uuid);
        }
        if id == CAddActor::PACKET_ID || id == CAddItemActor::PACKET_ID {
            return VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(entity.entity_id));
        }
        if id == CVibrationSignal::PACKET_ID {
            return CVibrationSignal::actor_target(payload) == Some(i64::from(entity.entity_id));
        }
        if id == pumpkin_protocol::bedrock::server::actor_event::SActorEvent::PACKET_ID {
            return entity.entity_type == &EntityType::WARDEN
                && VarULong::read(&mut payload).is_ok_and(|id| id.0 == entity.entity_id as u64);
        }
        [
            CMoveActorDelta::PACKET_ID,
            CSetActorMotion::PACKET_ID,
            CSetActorData::PACKET_ID,
            CMobEffect::PACKET_ID,
            CMobEquipment::PACKET_ID,
            CMobArmorEquipment::PACKET_ID,
        ]
        .contains(&id)
            && VarULong::read(&mut payload).is_ok_and(|id| id.0 == entity.entity_id as u64)
    }

    fn lock_pairing_transitions(&self) -> std::sync::MutexGuard<'_, ()> {
        self.entity
            .get_entity()
            .tracking_pairing_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    // Called under the transition lock. Java events run later on the writer.
    fn begin_removal(&self, player: &Player, java_data: &OnceCell<Option<Bytes>>) -> bool {
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Some(data) = java_data.get_or_init(|| {
                    client
                        .serialize_packet(&CRemoveEntities::new(&[self.entity_id.into()]))
                        .ok()
                }) {
                    client.try_enqueue_packet(data.clone());
                }
                false
            }
            ClientPlatform::Bedrock(client) => {
                client.pending_actor_removals().insert(self.entity_id)
            }
            ClientPlatform::SimulatedPlayer(_) => false,
        }
    }

    fn finish_bedrock_removal(&self, player: &Player, world: &World) {
        let Some(client) = player.client.bedrock() else {
            return;
        };
        // A synchronous observer may re-pair this viewer, even on a replacement tracker.
        client.try_enqueue_client_packet(&CRemoveActor::new(VarLong(i64::from(self.entity_id))));
        let transition = self.lock_pairing_transitions();
        client.pending_actor_removals().remove(&self.entity_id);
        let current = world.entity_tracker.get_tracked_entity(self.entity_id);
        let tracker = current.as_deref().unwrap_or(self);
        let viewer = tracker
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&player.gameprofile.id)
            .cloned();
        drop(transition);
        if let Some(viewer) = viewer
            && std::ptr::eq(viewer.player.as_ref(), player)
        {
            tracker.send_pairing(&viewer);
        }
    }

    pub fn broadcast_removed(&self, world: &World) {
        let transition = self.lock_pairing_transitions();
        let mut viewers = {
            let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
            self.retired.store(true, Relaxed);
            self.lock_equipment_pairings().clear();
            self.bedrock_watchers.store(0, Relaxed);
            std::mem::take(&mut *viewers)
        };
        let java_data = OnceCell::new();
        viewers.retain(|_, viewer| self.begin_removal(&viewer.player, &java_data));
        drop(transition);
        for viewer in viewers.values() {
            self.finish_bedrock_removal(&viewer.player, world);
        }
    }

    /// Vanilla `TrackedEntity.removePlayer`: despawn on the client, only if it was paired.
    pub fn remove_player(&self, player: &Player) {
        let transition = self.lock_pairing_transitions();
        if self.remove_viewer(player, false) && self.begin_removal(player, &OnceCell::new()) {
            drop(transition);
            self.finish_bedrock_removal(player, &self.entity.get_entity().world.load());
        }
    }

    /// Only a client-side reset invalidates queued spawns. An ordered removal must
    /// preserve the spawn for any intervening entity events.
    pub fn forget_player(&self, player: &Player) {
        self.remove_viewer(player, true);
    }

    fn remove_viewer(&self, player: &Player, forget: bool) -> bool {
        use std::collections::hash_map::Entry;

        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        if let Entry::Occupied(entry) = viewers.entry(player.gameprofile.id)
            && std::ptr::eq(entry.get().player.as_ref(), player)
        {
            if player.client.bedrock().is_some() {
                self.bedrock_watchers.fetch_sub(1, Relaxed);
            }
            let viewer = entry.remove();
            self.lock_equipment_pairings()
                .remove(&player.gameprofile.id);
            if forget {
                viewer.forgotten.store(true, Ordering::Release);
            }
            true
        } else {
            false
        }
    }

    fn insert_viewer(&self, player: &Arc<Player>) -> Option<Arc<TrackingViewer>> {
        use std::collections::hash_map::Entry;

        let _transition = self.lock_pairing_transitions();
        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        if self.retired.load(Relaxed) || self.entity.get_entity().is_removed() {
            return None;
        }
        let Entry::Vacant(entry) = viewers.entry(player.gameprofile.id) else {
            return None;
        };
        let viewer = Arc::new(TrackingViewer {
            last_live_link: Mutex::default(),
            spawn_queued: AtomicBool::new(false),
            generation: self.next_viewer_generation.fetch_add(1, Relaxed),
            position_sync: AtomicCell::new(PositionSync::Current),
            position_result: AtomicCell::new(None),
            forgotten: AtomicBool::new(false),
            player: player.clone(),
        });
        entry.insert(viewer.clone());
        if self.entity.get_living_entity().is_some() {
            self.lock_equipment_pairings().insert(
                player.gameprofile.id,
                EquipmentPairingState {
                    viewer: player.clone(),
                    generation: viewer.generation,
                    java_items: FxHashMap::default(),
                    bedrock_items: FxHashMap::default(),
                    pending: Vec::new(),
                    needs_snapshot: false,
                    retry_in_flight: false,
                    spawned: false,
                },
            );
        }

        if let Some(client) = player.client.bedrock() {
            self.bedrock_watchers.fetch_add(1, Relaxed);
            if client.pending_actor_removals().contains(&self.entity_id) {
                return None;
            }
        }
        Some(viewer)
    }

    fn lock_current_viewer(&self, viewer: &Arc<TrackingViewer>) -> Option<impl Sized + '_> {
        self.lock_registered_viewer(viewer)
            .filter(|_| !self.entity.get_entity().is_removed())
    }

    fn lock_registered_viewer(&self, viewer: &Arc<TrackingViewer>) -> Option<impl Sized + '_> {
        let seen_by = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        (!self.retired.load(Relaxed)
            && seen_by
                .get(&viewer.player.gameprofile.id)
                .is_some_and(|current| Arc::ptr_eq(current, viewer)))
        .then_some(seen_by)
    }

    fn player_position_packet(&self) -> Option<Bytes> {
        let entity = self.entity.get_entity();
        let packet = CEntityPositionSync::new(
            self.entity_id.into(),
            entity.pos.load(),
            Vector3::default(),
            entity.yaw.load(),
            entity.pitch.load(),
            entity.head_yaw.load(),
            entity.on_ground.load(Relaxed),
        );
        JavaClient::encode_packet(&packet).ok()
    }

    /// Once a viewer misses a delta, its next position must be absolute.
    /// Keep the flag on the pairing so a new spawn starts with a clean baseline.
    pub(crate) fn send_player_move(
        &self,
        world: &World,
        movement: &impl ClientPacket,
        head: Option<&CHeadRot>,
    ) {
        use crate::plugin::server::packet::PacketSentEvent;
        const DEFER_AT: usize = 64 * 1024;

        let viewers = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        if viewers.is_empty() {
            return;
        }
        let observed = world
            .server
            .upgrade()
            .is_some_and(|server| server.plugin_manager.has_handlers::<PacketSentEvent>());
        let body = OnceCell::new();
        let rotation = OnceCell::new();
        for viewer in viewers.values() {
            let Some(client) = viewer.player.client.java() else {
                continue;
            };
            let state = viewer.position_sync.load();
            if state == PositionSync::Deferred {
                continue;
            }
            if state != PositionSync::Current
                || (!observed
                    && client.version.load() == CURRENT_MC_VERSION
                    && client.pending_bytes.load(Relaxed) >= DEFER_AT)
            {
                viewer.position_sync.store(PositionSync::Deferred);
                self.deferred_player_moves.store(true, Ordering::Release);
                continue;
            }
            if let Some(data) = body.get_or_init(|| JavaClient::encode_packet(movement).ok()) {
                client.try_enqueue_packet(data.clone());
            }
            if let Some(head) = head
                && let Some(data) = rotation.get_or_init(|| JavaClient::encode_packet(head).ok())
            {
                client.try_enqueue_packet(data.clone());
            }
        }
    }

    /// Send the final position even if the player stopped moving while a viewer was behind.
    pub(crate) fn flush_player_moves(&self, world: &World) {
        use crate::plugin::server::packet::PacketSentEvent;
        const RESUME_AT: usize = 16 * 1024;
        if !self.deferred_player_moves.swap(false, Ordering::Acquire) {
            return;
        }
        let observed = world
            .server
            .upgrade()
            .is_some_and(|server| server.plugin_manager.has_handlers::<PacketSentEvent>());
        let viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        let snapshot = OnceCell::new();
        let mut pending = false;
        for viewer in viewers.values() {
            use crate::net::java::Enqueued;
            use tokio::sync::oneshot::error::TryRecvError;

            let state = viewer.position_sync.load();
            if matches!(state, PositionSync::Current | PositionSync::Cancelled) {
                continue;
            }
            let Some(client) = viewer.player.client.java() else {
                continue;
            };
            if client.is_closed() {
                continue;
            }
            // A plugin can start observing packets while the viewer is behind.
            // Never base a delta on a correction the writer cancelled.
            if let Some(mut result) = viewer.position_result.take() {
                let sent = match result.try_recv() {
                    Err(TryRecvError::Empty) => {
                        viewer.position_result.store(Some(result));
                        pending = true;
                        continue;
                    }
                    outcome => matches!(outcome, Ok(true)),
                };
                if state == PositionSync::AwaitingWriter {
                    viewer.position_sync.store(if sent {
                        PositionSync::Current
                    } else {
                        PositionSync::Cancelled
                    });
                    continue;
                }
            }
            if !observed && client.pending_bytes.load(Relaxed) > RESUME_AT {
                pending = true;
                continue;
            }
            let Some(data) = snapshot.get_or_init(|| self.player_position_packet()) else {
                pending = true;
                continue;
            };
            match client.try_enqueue_position_sync(data.clone()) {
                Enqueued::Queued => viewer.position_sync.store(PositionSync::Current),
                Enqueued::Tracked(result) => {
                    viewer.position_sync.store(PositionSync::AwaitingWriter);
                    viewer.position_result.store(Some(result));
                    pending = true;
                }
                Enqueued::Dropped => pending = true,
            }
        }
        if pending {
            self.deferred_player_moves.store(true, Ordering::Release);
        }
    }

    fn tracking_viewers(&self) -> Vec<Arc<TrackingViewer>> {
        // A packet observer may remove this entity and take the write lock.
        self.seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    fn lock_viewer_generation_if_current<'a>(
        &'a self,
        recipient: &Arc<Player>,
        update: &'a TrackingUpdate<'_>,
        generation: u64,
    ) -> Option<impl Sized + 'a> {
        let motion_guard = update.lock_if_current()?;
        let viewers = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (std::ptr::eq(recipient.world().as_ref(), update.world)
            && viewers
                .get(&recipient.gameprofile.id)
                .is_some_and(|viewer| {
                    Arc::ptr_eq(&viewer.player, recipient) && generation == viewer.generation
                }))
        .then_some((motion_guard, viewers))
    }

    fn send_java_update<P: ClientPacket>(
        &self,
        packet: &P,
        update: &TrackingUpdate<'_>,
        retry: impl Fn(&Self) + Send + Copy + 'static,
    ) -> bool {
        let mut packet_data = None;
        let mut sent_to_all = true;
        for viewer in self.tracking_viewers() {
            let recipient = &viewer.player;
            if update.lock_if_current().is_none() {
                return false;
            }
            let Some(client) = recipient.client.java() else {
                continue;
            };
            let data = match &packet_data {
                Some(data) => data,
                None => match client.serialize_packet(packet) {
                    Ok(data) => packet_data.insert(data),
                    Err(WritingError::UnsupportedVersion(_)) => return false,
                    Err(error) => {
                        tracing::error!(
                            "Failed to serialize packet {} for version {:?}: {}",
                            std::any::type_name::<P>(),
                            CURRENT_MC_VERSION,
                            error
                        );
                        return false;
                    }
                },
            };
            let session = viewer.session();
            let sent = client.try_enqueue_entity_motion(
                packet,
                data.clone(),
                update.entity,
                || self.lock_viewer_generation_if_current(recipient, update, viewer.generation),
                move |tracker| {
                    if tracker.lock_pairing_session(session).is_some() {
                        retry(tracker);
                    }
                },
            );
            sent_to_all &= sent
                || client.is_closed()
                || self
                    .lock_viewer_generation_if_current(recipient, update, viewer.generation)
                    .is_none();
        }
        sent_to_all
    }

    fn send_bedrock_update<P: BClientPacket>(
        &self,
        packet_for: impl Fn(&Player) -> Option<P>,
        packet_is_current: impl Fn(&Player, &P) -> bool,
        update: &TrackingUpdate<'_>,
    ) -> bool {
        let mut sent_to_all = true;
        for viewer in self.bedrock_watchers_snapshot() {
            let recipient = &viewer.player;
            if update.lock_if_current().is_none() {
                return false;
            }
            let Some(client) = recipient.client.bedrock() else {
                continue;
            };
            let Some(packet) = packet_for(recipient) else {
                continue;
            };
            let data = match client.serialize_packet(&packet) {
                Ok(data) => data,
                Err(error) => {
                    tracing::error!(
                        "Failed to serialize bedrock packet {}: {}",
                        std::any::type_name::<P>(),
                        error
                    );
                    sent_to_all = false;
                    continue;
                }
            };
            let sent = client.try_enqueue_actor_movement(data, self.entity_id as u64, || {
                self.lock_viewer_generation_if_current(recipient, update, viewer.generation)
                    .filter(|_| packet_is_current(recipient, &packet))
            });
            sent_to_all &= sent
                || client.is_closed()
                || self
                    .lock_viewer_generation_if_current(recipient, update, viewer.generation)
                    .is_none();
        }
        sent_to_all
    }

    fn bedrock_relationship_is_current(&self, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::bedrock::client::CSetActorLink;

        if !VarUInt::read(&mut payload).is_ok_and(|id| id.0 == CSetActorLink::PACKET_ID as u32) {
            return true;
        }
        let Ok(carrier) = VarLong::read(&mut payload) else {
            return false;
        };
        let Ok(rider) = VarLong::read(&mut payload) else {
            return false;
        };
        let actor = i64::from(self.entity_id);
        if carrier.0 != actor && rider.0 != actor {
            return true;
        }
        let Ok(expected) = u8::read(&mut payload) else {
            return false;
        };
        let world = self.entity.get_entity().world.load();
        let Some(entity) = i32::try_from(carrier.0)
            .ok()
            .and_then(|id| world.get_entity_by_id(id))
        else {
            return expected == 0;
        };
        let Ok(current) = entity.get_entity().passengers.try_lock() else {
            return true;
        };
        current
            .iter()
            .position(|passenger| i64::from(passenger.get_entity().entity_id) == rider.0)
            .map_or(0, |index| if index == 0 { 1 } else { 2 })
            == expected
    }

    fn lock_equipment_pairings(&self) -> std::sync::MutexGuard<'_, EquipmentPairings> {
        self.pairing_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn current_equipment_pairing(
        pairings: &mut EquipmentPairings,
        session: ViewerSession,
    ) -> Option<&mut EquipmentPairingState> {
        pairings
            .get_mut(&session.viewer)
            .filter(|state| state.generation == session.generation)
    }

    fn try_equipment_snapshot(&self, living: &LivingEntity) -> Option<EntityEquipment> {
        let mut snapshot = match living.entity_equipment.try_lock() {
            Ok(gear) => gear.clone(),
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner().clone(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        if let Some(player) = self.entity.get_player() {
            let inventory = player.inventory();
            let main = match inventory.main_inventory.try_read() {
                Ok(main) => main,
                Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return None,
            };
            let hand = main
                .get(inventory.get_selected_slot() as usize)
                .cloned()
                .unwrap_or_else(|| ItemStack::EMPTY.clone());
            snapshot.put(&EquipmentSlot::MAIN_HAND, hand);
        }
        Some(snapshot)
    }

    fn send_pairing_equipment(
        &self,
        living: &LivingEntity,
        player: &Arc<Player>,
        session: ViewerSession,
    ) {
        let Some(snapshot) = self.try_equipment_snapshot(living) else {
            if let Some(state) =
                Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
            {
                state.spawned = true;
                state.needs_snapshot = true;
                self.equipment_retry_pending.store(true, Relaxed);
            }
            return;
        };
        let mut slots = Vec::new();
        self.add_equipment_snapshot_slots(&snapshot, session, &mut slots);
        self.send_equipment_pairing(living, player, session, snapshot, slots, 2);
    }

    fn add_equipment_snapshot_slots(
        &self,
        snapshot: &EntityEquipment,
        session: ViewerSession,
        slots: &mut Vec<EquipmentSlot>,
    ) {
        use pumpkin_protocol::bedrock::server::inventory_transaction::WINDOW_ID_OFF_HAND;

        let mut include = |slot: &EquipmentSlot| {
            if !slots.contains(slot) {
                slots.push(slot.clone());
            }
        };
        for (slot, stack) in &snapshot.equipment {
            if !stack.is_empty() {
                include(slot);
            }
        }
        // A slot already sent to this pairing may now be empty.
        let mut pairings = self.lock_equipment_pairings();
        let Some(state) = Self::current_equipment_pairing(&mut pairings, session) else {
            return;
        };
        for slot in [
            EquipmentSlot::MAIN_HAND,
            EquipmentSlot::OFF_HAND,
            EquipmentSlot::SADDLE,
        ]
        .iter()
        .chain(&Self::ARMOR_SLOTS)
        {
            if state.java_items.contains_key(&slot.discriminant()) {
                include(slot);
            }
        }

        for group in state.bedrock_items.keys() {
            match group {
                BedrockUpdate::Hand(0) => include(&EquipmentSlot::MAIN_HAND),
                BedrockUpdate::Hand(container) if *container == WINDOW_ID_OFF_HAND as u8 => {
                    include(&EquipmentSlot::OFF_HAND);
                }
                BedrockUpdate::Armor => include(&EquipmentSlot::HEAD),
                _ => {}
            }
        }
    }

    fn send_equipment_pairing(
        &self,
        living: &LivingEntity,
        player: &Player,
        session: ViewerSession,
        mut snapshot: EntityEquipment,
        mut slots: Vec<EquipmentSlot>,
        attempts: usize,
    ) {
        let _pairing = EquipmentPairing {
            tracker: self,
            session,
        };
        let mut needs_snapshot = false;
        for _ in 0..attempts {
            if slots.is_empty() || living.entity.is_removed() {
                return;
            }
            if player.client.java().is_some() {
                let mut pairings = self.lock_equipment_pairings();
                let Some(state) = Self::current_equipment_pairing(&mut pairings, session) else {
                    return;
                };
                slots.retain(|slot| {
                    !state
                        .java_items
                        .get(&slot.discriminant())
                        .is_some_and(|sent| {
                            Self::equipment_stacks_match(
                                snapshot.equipment.get(slot),
                                Some(sent),
                                false,
                            )
                        })
                });
            }
            slots = match player.client.as_ref() {
                ClientPlatform::Java(client) => self
                    .java_equipment_update(slots.into_iter().map(|slot| {
                        let stack = snapshot.get(&slot);
                        (slot, stack)
                    }))
                    .map_or_else(Vec::new, |update| {
                        self.send_java_equipment(client, living, &update, session)
                    }),
                ClientPlatform::Bedrock(client) => {
                    self.send_bedrock_pairing(client, living, &snapshot, &slots, session)
                }
                ClientPlatform::SimulatedPlayer(_) => Vec::new(),
            };
            let Some(next) = self.try_equipment_snapshot(living) else {
                // A previously sent slot may have been cleared while the snapshot was busy.
                for slot in snapshot.equipment.keys() {
                    if !slots.contains(slot) {
                        slots.push(slot.clone());
                    }
                }
                needs_snapshot = true;
                break;
            };
            let bedrock = player.client.bedrock().is_some();
            for slot in snapshot.equipment.keys().chain(next.equipment.keys()) {
                if !Self::equipment_stacks_match(
                    snapshot.equipment.get(slot),
                    next.equipment.get(slot),
                    bedrock,
                ) && !slots.contains(slot)
                {
                    slots.push(slot.clone());
                }
            }
            snapshot = next;
        }
        if (needs_snapshot || !slots.is_empty())
            && let Some(state) =
                Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
        {
            for slot in slots {
                if !state.pending.contains(&slot) {
                    state.pending.push(slot);
                }
            }
            state.needs_snapshot |= needs_snapshot;
            self.equipment_retry_pending.store(true, Relaxed);
        }
    }

    fn flush_pairing_equipment(&self) {
        if !self.equipment_retry_pending.load(Relaxed)
            || !self.equipment_retry_pending.swap(false, Relaxed)
        {
            return;
        }
        let Some(living) = self.entity.get_living_entity() else {
            return;
        };
        let pending = self
            .lock_equipment_pairings()
            .iter_mut()
            .filter(|(_, state)| {
                !state.retry_in_flight && (state.needs_snapshot || !state.pending.is_empty())
            })
            .map(|(&viewer, state)| {
                state.retry_in_flight = true;
                EquipmentPairingRetry {
                    player: state.viewer.clone(),
                    session: ViewerSession {
                        viewer,
                        generation: state.generation,
                    },
                    slots: std::mem::take(&mut state.pending),
                    needs_snapshot: std::mem::take(&mut state.needs_snapshot),
                }
            })
            .collect::<Vec<_>>();
        for EquipmentPairingRetry {
            player,
            session,
            mut slots,
            needs_snapshot,
        } in pending
        {
            // An earlier viewer's callback can change equipment or deliver a slot.
            let snapshot = self.try_equipment_snapshot(living);
            let snapshot_busy = snapshot.is_none();
            if let Some(snapshot) = snapshot {
                if needs_snapshot {
                    self.add_equipment_snapshot_slots(&snapshot, session, &mut slots);
                }
                self.send_equipment_pairing(
                    living,
                    &player,
                    session,
                    snapshot,
                    std::mem::take(&mut slots),
                    1,
                );
            }
            let _pairing = EquipmentPairing {
                tracker: self,
                session,
            };
            if let Some(state) =
                Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
            {
                if snapshot_busy {
                    state.needs_snapshot |= needs_snapshot;
                    for slot in slots {
                        if !state.pending.contains(&slot) {
                            state.pending.push(slot);
                        }
                    }
                }
                state.retry_in_flight = false;
                if state.needs_snapshot || !state.pending.is_empty() {
                    self.equipment_retry_pending.store(true, Relaxed);
                }
            }
        }
    }

    const ARMOR_SLOTS: [EquipmentSlot; 5] = [
        EquipmentSlot::HEAD,
        EquipmentSlot::CHEST,
        EquipmentSlot::LEGS,
        EquipmentSlot::FEET,
        EquipmentSlot::BODY,
    ];

    fn send_bedrock_pairing(
        &self,
        client: &BedrockClient,
        living: &LivingEntity,
        snapshot: &EntityEquipment,
        slots: &[EquipmentSlot],
        session: ViewerSession,
    ) -> Vec<EquipmentSlot> {
        let mut stale = Vec::new();
        for slot in [EquipmentSlot::MAIN_HAND, EquipmentSlot::OFF_HAND] {
            if slots.contains(&slot)
                && self.send_bedrock_hand(client, living, &slot, &snapshot.get(&slot), session)
            {
                stale.push(slot);
            }
        }
        if slots.iter().any(|slot| Self::ARMOR_SLOTS.contains(slot))
            && self.send_bedrock_armor(client, living, snapshot, session)
        {
            // Armor is sent and retried as one group.
            stale.push(EquipmentSlot::HEAD);
        }
        stale
    }

    fn equipment_stacks_match(
        current: Option<&ItemStack>,
        snapshot: Option<&ItemStack>,
        bedrock: bool,
    ) -> bool {
        let current = current.filter(|stack| !stack.is_empty());
        match (current, snapshot.filter(|stack| !stack.is_empty())) {
            (Some(current), Some(snapshot)) => {
                current.are_equal(snapshot) && (!bedrock || current.uid == snapshot.uid)
            }
            (None, None) => true,
            _ => false,
        }
    }

    fn java_equipment_update(
        &self,
        slots: impl IntoIterator<Item = (EquipmentSlot, ItemStack)>,
    ) -> Option<JavaEquipmentUpdate> {
        let (slots, equipment): (Vec<_>, Vec<_>) = slots
            .into_iter()
            .map(|(slot, stack)| {
                let id = slot.discriminant();
                (slot, (id, ItemStackSerializer::from(stack)))
            })
            .unzip();
        if slots.is_empty() || self.entity.get_entity().is_removed() {
            return None;
        }
        let packet = CSetEquipment::new(self.entity_id.into(), equipment);
        let data = JavaClient::encode_packet(&packet).ok()?;
        Some(JavaEquipmentUpdate {
            slots,
            packet,
            data,
        })
    }

    fn send_java_equipment(
        &self,
        client: &JavaClient,
        living: &LivingEntity,
        update: &JavaEquipmentUpdate,
        session: ViewerSession,
    ) -> Vec<EquipmentSlot> {
        // Java observes packets on the writer. Order the snapshot and the enqueue
        // with equipment changes, then let the writer handle client resets.
        let gear = EquippedStacks::lock(living, self.entity.get_player());
        let viewers = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        let Some(viewer) = viewers.get(&session.viewer).filter(|viewer| {
            viewer.generation == session.generation && !living.entity.is_removed()
        }) else {
            return Vec::new();
        };
        let mut stale = Vec::new();
        let mut delivered = Vec::new();
        for (slot, (id, stack)) in update.slots.iter().zip(&update.packet.equipment) {
            if gear.matches(slot, Some(&stack.0), false) {
                delivered.push((*id, stack));
            } else {
                stale.push(slot.clone());
            }
        }
        let data = if stale.is_empty() {
            update.data.clone()
        } else {
            if delivered.is_empty() {
                return stale;
            }
            let packet = CSetEquipment::new(
                self.entity_id.into(),
                delivered
                    .iter()
                    .map(|(id, stack)| (*id, ItemStackSerializer::from(stack.0.as_ref().clone())))
                    .collect(),
            );
            let Ok(data) = client.serialize_packet(&packet) else {
                return stale;
            };
            data
        };
        self.enqueue_java_pairing(client, viewer, data, None);
        if let Some(state) =
            Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
                .filter(|s| s.spawned)
        {
            for (id, stack) in delivered {
                state.java_items.insert(id, stack.0.as_ref().clone());
            }
        }
        stale
    }

    fn send_bedrock_hand(
        &self,
        client: &BedrockClient,
        living: &LivingEntity,
        slot: &EquipmentSlot,
        stack: &ItemStack,
        session: ViewerSession,
    ) -> bool {
        use pumpkin_protocol::bedrock::server::inventory_transaction::WINDOW_ID_OFF_HAND;
        let container_id = if *slot == EquipmentSlot::OFF_HAND {
            WINDOW_ID_OFF_HAND as u8
        } else {
            0
        };
        let packet = living.bedrock_hand_packet(stack, container_id);
        let group = BedrockUpdate::Hand(container_id);
        self.send_bedrock_equipment(client, living, &packet, group, session, |current| {
            current.matches(slot, Some(stack), true)
        })
    }

    fn send_bedrock_armor(
        &self,
        client: &BedrockClient,
        living: &LivingEntity,
        snapshot: &EntityEquipment,
        session: ViewerSession,
    ) -> bool {
        let packet = living.bedrock_armor_from_equipment(snapshot, &[]);
        let group = BedrockUpdate::Armor;
        self.send_bedrock_equipment(client, living, &packet, group, session, |current| {
            Self::ARMOR_SLOTS
                .iter()
                .all(|slot| current.matches(slot, snapshot.equipment.get(slot), true))
        })
    }

    fn send_bedrock_equipment<P: BClientPacket>(
        &self,
        client: &BedrockClient,
        living: &LivingEntity,
        packet: &P,
        group: BedrockUpdate,
        session: ViewerSession,
        matches: impl Fn(&EquippedStacks<'_>) -> bool,
    ) -> bool {
        let Ok(data) = client.serialize_packet(packet) else {
            return false;
        };
        let previously_delivered =
            Self::current_equipment_pairing(&mut self.lock_equipment_pairings(), session)
                .is_some_and(|state| state.bedrock_items.get(&group) == Some(&data));
        if previously_delivered {
            return !matches(&EquippedStacks::lock(living, self.entity.get_player()));
        }
        let canonical = data.clone();
        let stale = Cell::new(false);
        let active = Cell::new(true);
        client.try_enqueue_packet_data_projecting(
            data,
            || {
                let gear = EquippedStacks::lock(living, self.entity.get_player());
                let viewing = self.lock_pairing_session(session);
                active.set(viewing.is_some());
                stale.set(active.get() && !matches(&gear));
                let pairings = active.get().then(|| self.lock_equipment_pairings());
                (gear, viewing, pairings)
            },
            |data, primary, _| {
                // Foreign replacements cannot be checked against current actor and slot IDs.
                if (!active.get() || stale.get()) && !client.is_current_protocol() {
                    return None;
                }
                if !primary && active.get() && !self.bedrock_relationship_is_current(&data) {
                    return None;
                }
                if !active.get() {
                    return (!primary && !self.is_bedrock_pairing_actor(&data)).then_some(data);
                }
                (!stale.get() || (!primary && !group.overlaps(self.entity_id, &data)))
                    .then_some(data)
            },
            |data, primary, (_, _, pairings)| {
                // The primary retains its typed group even if the translator changes its encoding.
                if let Some(state) = pairings
                    .as_deref_mut()
                    .and_then(|records| Self::current_equipment_pairing(records, session))
                    .filter(|state| state.spawned)
                    && (primary || group.overlaps(self.entity_id, data))
                {
                    state.bedrock_items.insert(group, canonical.clone());
                }
            },
        );
        stale.get()
    }

    pub(crate) fn broadcast_equipment(
        &self,
        living: &LivingEntity,
        equipment: &[(EquipmentSlot, ItemStack)],
    ) {
        let viewers = self.tracking_viewers();
        let java = viewers
            .iter()
            .any(|viewer| viewer.player.client.java().is_some())
            .then(|| self.java_equipment_update(equipment.iter().cloned()))
            .flatten();
        let armor_changed = equipment
            .iter()
            .any(|(slot, _)| Self::ARMOR_SLOTS.contains(slot));
        for viewer in viewers {
            let session = viewer.session();
            match viewer.player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    if let Some(update) = &java {
                        self.send_java_equipment(client, living, update, session);
                    }
                }
                ClientPlatform::Bedrock(client) => {
                    for (slot, stack) in equipment {
                        if *slot == EquipmentSlot::MAIN_HAND || *slot == EquipmentSlot::OFF_HAND {
                            self.send_bedrock_hand(client, living, slot, stack, session);
                        }
                    }
                    if armor_changed {
                        let snapshot = living
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        if equipment.iter().any(|(slot, stack)| {
                            Self::ARMOR_SLOTS.contains(slot)
                                && Self::equipment_stacks_match(
                                    snapshot.equipment.get(slot),
                                    Some(stack),
                                    true,
                                )
                        }) {
                            self.send_bedrock_armor(client, living, &snapshot, session);
                        }
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }
    }

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, packet: &P, _world: &World) {
        self.broadcast_tracking_java(packet, self.tracking_viewers().iter());
    }

    pub(crate) fn send_to_java_observers<P: ClientPacket>(&self, packet: &P) {
        let viewers = self.tracking_viewers();
        self.broadcast_tracking_java(
            packet,
            viewers
                .iter()
                .filter(|viewer| viewer.player.entity_id() != self.entity_id),
        );
    }

    fn broadcast_tracking_java<'a, P: ClientPacket>(
        &self,
        packet: &P,
        viewers: impl Iterator<Item = &'a Arc<TrackingViewer>>,
    ) {
        let mut packet_data = None;
        for viewer in viewers {
            let Some(client) = viewer.player.client.java() else {
                continue;
            };
            let data = match &packet_data {
                Some(data) => data,
                None => match JavaClient::encode_packet(packet) {
                    Ok(data) => packet_data.insert(data),
                    Err(pumpkin_protocol::ser::WritingError::UnsupportedVersion(_)) => return,
                    Err(err) => {
                        tracing::error!(
                            "Failed to serialize tracked packet {}: {}",
                            std::any::type_name::<P>(),
                            err
                        );
                        return;
                    }
                },
            };
            if let Some(_pairing) = self.lock_pairing_session(viewer.session()) {
                self.enqueue_java_pairing(client, viewer, data.clone(), None);
            }
        }
    }

    fn broadcast_tracking_bedrock<'a, P: BClientPacket>(
        &self,
        packet: &P,
        viewers: impl Iterator<Item = &'a Arc<TrackingViewer>>,
    ) {
        for viewer in viewers {
            let Some(client) = viewer.player.client.bedrock() else {
                continue;
            };
            match client.serialize_packet(packet) {
                Ok(data) => {
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| self.lock_pairing_session(viewer.session()),
                        |_| None,
                    );
                }
                Err(err) => tracing::error!(
                    "Failed to serialize bedrock packet {}: {}",
                    std::any::type_name::<P>(),
                    err
                ),
            }
        }
    }

    pub fn send_to_tracking_players_bedrock<P: BClientPacket + Sync>(
        &self,
        packet: &P,
        _world: &World,
    ) {
        if self.entity.get_entity().entity_type == &EntityType::WARDEN {
            self.send_bedrock_if(packet, |_| true);
            return;
        }
        for viewer in self.bedrock_watchers_snapshot() {
            self.send_bedrock_viewer(&viewer, packet, || Some(()));
        }
    }

    /// Observers run synchronously and may remove an actor or replace its pairing.
    /// Snapshot recipients, then validate the exact pairing through enqueue.
    fn send_bedrock_viewer<P: BClientPacket + Sync, G>(
        &self,
        viewer: &Arc<TrackingViewer>,
        packet: &P,
        lock_update: impl FnOnce() -> Option<G>,
    ) -> bool {
        let Some(client) = viewer.player.client.bedrock() else {
            return false;
        };
        if self.lock_current_viewer(viewer).is_none() {
            return false;
        }
        client.serialize_packet(packet).is_ok_and(|bytes| {
            let lock_current = || Some((lock_update()?, self.lock_current_viewer(viewer)?));
            // A translator can deliberately omit an unsupported update. Unlike
            // actor pairing, this needs no replacement to finish the send.
            if !client.is_current_protocol() {
                return client.try_enqueue_packet_data_filtering(
                    bytes,
                    |_| lock_current(),
                    |_| None,
                );
            }
            let original = bytes.clone();
            let replaces = |extra: &Bytes| {
                if *extra == original {
                    return true;
                }
                let mut payload = extra.as_ref();
                matches!(
                    P::PACKET_ID,
                    CSetActorData::PACKET_ID | CVibrationSignal::PACKET_ID
                ) && VarUInt::read(&mut payload).is_ok_and(|id| id.0 as i32 == P::PACKET_ID)
                    && self.is_bedrock_pairing_actor(extra)
            };
            client.try_enqueue_with_replacement(bytes, lock_current, replaces, |extra| {
                (extra != original && !self.is_bedrock_pairing_actor(&extra)).then_some(extra)
            })
        })
    }

    pub(crate) fn send_warden_vibration(
        &self,
        signal: &CVibrationSignal,
        nearby: impl Fn(&Player) -> bool,
    ) -> bool {
        self.send_bedrock_if(signal, |viewer| nearby(&viewer.player))
    }

    fn send_bedrock_if<P: BClientPacket + Sync>(
        &self,
        packet: &P,
        include: impl Fn(&TrackingViewer) -> bool,
    ) -> bool {
        let mut any = false;
        for viewer in self.bedrock_watchers_snapshot() {
            if viewer.spawn_queued.load(Ordering::Acquire) && include(&viewer) {
                any |= self.send_bedrock_viewer(&viewer, packet, || Some(()));
            }
        }
        any
    }

    pub fn send_to_tracking_players_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
        world: &World,
    ) {
        if self.entity.get_entity().entity_type == &EntityType::WARDEN {
            self.send_to_tracking_players(je_packet, world);
            self.send_bedrock_if(be_packet, |_| true);
            return;
        }
        let seen_by = self.tracking_viewers();
        self.broadcast_tracking_java(je_packet, seen_by.iter());
        if self.has_bedrock_watchers() {
            self.broadcast_tracking_bedrock(be_packet, seen_by.iter());
        }
    }

    pub fn send_to_tracking_players_and_self<P: ClientPacket + Sync>(
        &self,
        packet: &P,
        world: &World,
    ) {
        self.send_to_tracking_players(packet, world);
        if let Some(player) = self.entity.get_player() {
            player.try_send_client_packet(packet);
        }
    }

    pub fn send_to_tracking_players_and_self_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
        world: &World,
    ) {
        self.send_to_tracking_players_editioned(je_packet, be_packet, world);
        if let Some(player) = self.entity.get_player() {
            player.try_enqueue_packet_editioned(je_packet, be_packet);
        }
    }

    pub fn send_to_tracking_players_filtered<P: ClientPacket + Sync, F: Fn(&Player) -> bool>(
        &self,
        packet: &P,
        _world: &World,
        filter: F,
    ) {
        let seen_by = self.tracking_viewers();
        self.broadcast_tracking_java(
            packet,
            seen_by.iter().filter(|viewer| filter(&viewer.player)),
        );
    }

    pub fn send_to_tracking_players_filtered_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
        F: Fn(&Player) -> bool,
    >(
        &self,
        je_packet: &J,
        be_packet: &B,
        _world: &World,
        filter: F,
    ) {
        let seen_by = self.tracking_viewers();
        let viewers = seen_by.iter().filter(|viewer| filter(&viewer.player));
        if !self.has_bedrock_watchers() {
            self.broadcast_tracking_java(je_packet, viewers);
            return;
        }
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();
        for viewer in viewers {
            match viewer.player.client.as_ref() {
                ClientPlatform::Java(_) => java_recipients.push(viewer),
                ClientPlatform::Bedrock(_) => bedrock_recipients.push(viewer),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }
        self.broadcast_tracking_java(je_packet, java_recipients.into_iter());
        self.broadcast_tracking_bedrock(be_packet, bedrock_recipients.into_iter());
    }
}

type PassengerDelivery = Box<dyn FnOnce() + Send + Sync>;
type UnlinkQueues = DashMap<i64, VecDeque<PassengerDelivery>>;

// No map guard survives a packet callback, including on unwind.
pub(crate) struct UnlinkDispatch<'a> {
    tracker: &'a EntityTracker,
    rider: i64,
    active: bool,
}

impl UnlinkDispatch<'_> {
    pub(crate) fn drain(mut self) {
        loop {
            let next = {
                let Some(mut queue) = self.tracker.pending_unlinks.get_mut(&self.rider) else {
                    self.active = false;
                    return;
                };
                queue.pop_front()
            };
            if let Some(send) = next {
                send();
            } else if self
                .tracker
                .pending_unlinks
                .remove_if(&self.rider, |_, queue| queue.is_empty())
                .is_some()
            {
                self.active = false;
                return;
            }
        }
    }
}

impl Drop for UnlinkDispatch<'_> {
    fn drop(&mut self) {
        if self.active
            && self
                .tracker
                .pending_unlinks
                .remove_if(&self.rider, |_, queue| queue.is_empty())
                .is_none()
        {
            // A nested ride already committed. Resume its validated deliveries
            // on the next tracker tick, outside the panicking callback.
            self.tracker
                .interrupted_unlinks
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(self.rider);
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
pub(crate) struct PendingLink {
    viewer: i32,
    vehicle: i32,
    rider: i32,
    revision: u64,
}

impl PendingLink {
    fn role(&self, passengers: &[Arc<dyn EntityBase>]) -> Option<u8> {
        passengers
            .iter()
            .position(|p| {
                let entity = p.get_entity();
                entity.entity_id == self.rider
                    && entity.riding_revision() == self.revision
                    && !entity.is_removed()
            })
            .map(|seat| if seat == 0 { 1 } else { 2 })
    }
}

fn watched_chunk_bounds(player: &Player) -> (Vector2<i32>, Vector2<i32>) {
    let view = player.watched_section.load();
    // Cylindrical includes an extra two chunks along each axis.
    let distance = i32::from(view.view_distance.get()) + 2;
    let center = view.center;
    (
        Vector2::new(
            center.x.saturating_sub(distance),
            center.y.saturating_sub(distance),
        ),
        Vector2::new(
            center.x.saturating_add(distance),
            center.y.saturating_add(distance),
        ),
    )
}

/// A set of players or entities waiting for a visibility update.
///
/// The world combines batches that need any of the same regions before
/// comparing player positions with the entities they might see.
#[derive(Default)]
pub(in crate::world) struct TrackingBatch {
    pub(in crate::world) players: Vec<Arc<Player>>,
    pub(in crate::world) entities: Vec<Arc<TrackedEntity>>,
}

impl TrackingBatch {
    pub(in crate::world) fn routes(&self, world: &World) -> Option<Vec<RegionRoute>> {
        Self::routes_for(world, &self.players, &self.entities)
    }

    fn current_player(world: &World, player: &Arc<Player>) -> bool {
        std::ptr::eq(player.world().as_ref(), world)
            && world
                .get_player_by_id(player.entity_id())
                .is_some_and(|p| Arc::ptr_eq(&p, player))
    }

    // The independent plan predates entity movement. A stationary player in
    // another batch can see the arrival without having seen the departure.
    fn destination_viewers(world: &World, entities: &[Arc<TrackedEntity>]) -> Vec<Arc<Player>> {
        let destinations: FxHashSet<_> =
            entities.iter().filter_map(|t| t.entered_chunk()).collect();
        if destinations.is_empty() {
            return Vec::new();
        }
        world
            .players
            .load()
            .iter()
            .filter(|player| {
                let view = player.watched_section.load();
                destinations
                    .iter()
                    .any(|pos| view.is_within_distance(pos.x, pos.y))
            })
            .cloned()
            .collect()
    }

    /// Include current viewers as well as players who can see into the region.
    /// A player who just walked out of range still needs the removal packet.
    pub(in crate::world) fn routes_for(
        world: &World,
        players: &[Arc<Player>],
        entities: &[Arc<TrackedEntity>],
    ) -> Option<Vec<RegionRoute>> {
        let directory = world.regions();
        let mut routes = FxHashSet::default();
        for player in players {
            if !Self::current_player(world, player) {
                return None;
            }
            let member = player.get_entity().region_member();
            let route = directory.published_region_for_member(member)?;
            routes.insert(route);
            let (min, max) = watched_chunk_bounds(player);
            if !directory.covers_member_area(route, member, min, max) {
                routes.extend(directory.routes_in_area(min, max));
            }
        }
        if players.len() < world.players.load().len() {
            for viewer in Self::destination_viewers(world, entities) {
                routes.insert(
                    directory.published_region_for_member(viewer.get_entity().region_member())?,
                );
            }
        }
        for tracked in entities {
            let entity = tracked.entity.get_entity();
            routes.insert(directory.published_region_for_member(entity.region_member())?);
            routes.extend(directory.region_at(entity.chunk_pos.load()));
            for viewer in tracked
                .seen_by
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
            {
                routes.insert(
                    directory
                        .published_region_for_member(viewer.player.get_entity().region_member())?,
                );
            }
        }
        Some(routes.into_iter().collect())
    }

    pub(in crate::world) fn apply(world: &World, batches: Vec<Self>) {
        if let [batch] = batches.as_slice() {
            Self::apply_in_region(world, &batch.players, &batch.entities);
            return;
        }
        let mut players = Vec::new();
        let mut entities = Vec::new();
        for batch in batches {
            players.extend(batch.players);
            entities.extend(batch.entities);
        }
        Self::apply_in_region(world, &players, &entities);
    }

    /// Updates visibility while the caller holds the regions returned by [`Self::routes_for`].
    pub(in crate::world) fn apply_in_region(
        world: &World,
        players: &[Arc<Player>],
        entities: &[Arc<TrackedEntity>],
    ) {
        // A fallback may own all of this world after a player has moved to
        // another one. Its velocity and tracker now belong to the destination.
        let velocity_batch = crate::net::java::PacketBatch::new(players.iter().map(AsRef::as_ref));
        let mut viewers = Vec::with_capacity(players.len());
        for player in players {
            if Self::current_player(world, player) {
                player.send_velocity_changes();
                viewers.push(player.clone());
            }
        }
        drop(velocity_batch);
        let current = |tracked: &Arc<TrackedEntity>| {
            let entity = tracked.entity.get_entity();
            !tracked.retired.load(Relaxed)
                && !entity.is_removed()
                && std::ptr::eq(entity.world.load().as_ref(), world)
                && world
                    .entity_tracker
                    .entity_map
                    .get(&tracked.entity_id)
                    .is_some_and(|entry| Arc::ptr_eq(entry.value(), tracked))
        };
        let live;
        let entities = if entities.iter().all(current) {
            entities
        } else {
            live = entities
                .iter()
                .filter(|tracked| current(tracked))
                .cloned()
                .collect::<Vec<_>>();
            &live
        };
        // Late viewers need visibility updates, but their own velocity waits
        // for the turn that owns them.
        if viewers.len() < world.players.load().len() {
            let mut seen: FxHashSet<_> = viewers.iter().map(|p| p.gameprofile.id).collect();
            for player in Self::destination_viewers(world, entities) {
                if seen.insert(player.gameprofile.id) && Self::current_player(world, &player) {
                    viewers.push(player);
                }
            }
            for tracked in entities {
                for (id, viewer) in tracked
                    .seen_by
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                {
                    if seen.insert(*id) && Self::current_player(world, &viewer.player) {
                        viewers.push(viewer.player.clone());
                    }
                }
            }
        }
        EntityTracker::update_tracked(world, entities, &viewers);
    }
}

/// Groups tracked entities by the region responsible for their updates.
/// Viewers can change between ticks, so check them again before updating
/// this group on its own.
pub(in crate::world) struct TrackingRegion {
    pub(in crate::world) scheduler: Arc<RegionScheduler<()>>,
    pub(in crate::world) entities: Vec<Arc<TrackedEntity>>,
}

impl TrackingRegion {
    pub(in crate::world) fn unwatched(&self) -> bool {
        self.entities.iter().all(|tracked| {
            !tracked.retired.load(Relaxed)
                && tracked.entity.get_player().is_none()
                && (tracked.entered_chunk().is_none()
                    || tracked
                        .entity
                        .get_entity()
                        .world
                        .load()
                        .players
                        .load()
                        .is_empty())
                && !tracked.has_viewers()
        })
    }

    pub(in crate::world) fn update_unwatched(&self, world: &World) {
        for tracked in &self.entities {
            let pos = chunk_section_from_pos(&tracked.entity.get_entity().block_pos.load());
            tracked.last_section_pos.store(pos);
            tracked.pos_dirty.swap(false, Relaxed);
            tracked.send_changes(world);
        }
    }
}

pub(in crate::world) struct TrackingGroups {
    pub(in crate::world) revision: u64,
    pub(in crate::world) regions: Vec<TrackingRegion>,
}

/// Maintains a world's tracked entities and their pairings with players.
///
/// The tracker rebuilds its regional lists when entities enter or leave
/// the world or change regions. If only the viewers change, it can reuse
/// the same lists.
pub struct EntityTracker {
    groups: Mutex<Option<Arc<TrackingGroups>>>,
    pending_links: Mutex<FxHashSet<PendingLink>>,
    pending_unlinks: UnlinkQueues,
    interrupted_unlinks: Mutex<Vec<i64>>,
    pub entity_map: DashMap<i32, Arc<TrackedEntity>>,
}

impl Default for EntityTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityTracker {
    // Reserve while the old attachment is still locked. Even callbacks
    // publishing the first detach metadata may start another ride.
    pub(crate) fn begin_unlink(&self, id: i32) -> Option<UnlinkDispatch<'_>> {
        let rider = i64::from(id);
        let dashmap::mapref::entry::Entry::Vacant(entry) = self.pending_unlinks.entry(rider) else {
            return None;
        };
        entry.insert(VecDeque::new());
        Some(UnlinkDispatch {
            tracker: self,
            rider,
            active: true,
        })
    }

    pub(crate) fn unlink_pending(&self, rider: i32) -> bool {
        self.pending_unlinks.contains_key(&i64::from(rider))
    }

    pub(crate) fn after_unlink(&self, rider: i32, send: impl FnOnce() + Send + Sync + 'static) {
        if let Some(mut queue) = self.pending_unlinks.get_mut(&i64::from(rider)) {
            queue.push_back(Box::new(send));
        } else {
            send();
        }
    }

    #[must_use]
    pub fn new() -> Self {
        Self {
            groups: Mutex::default(),
            entity_map: DashMap::new(),
            pending_unlinks: DashMap::new(),
            pending_links: Mutex::default(),
            interrupted_unlinks: Mutex::default(),
        }
    }

    #[must_use]
    pub fn get_tracked_entity(&self, entity_id: i32) -> Option<Arc<TrackedEntity>> {
        self.entity_map.get(&entity_id).map(|r| r.value().clone())
    }

    #[must_use]
    pub fn has_entity_with_id(&self, entity_id: i32) -> bool {
        self.entity_map.contains_key(&entity_id)
    }

    #[must_use]
    pub fn is_tracked_by_any_player(&self, entity_id: i32) -> bool {
        self.entity_map
            .get(&entity_id)
            .is_some_and(|t| t.has_viewers())
    }

    pub fn for_each_entity_tracked_by<F: FnMut(&Arc<dyn EntityBase>)>(
        &self,
        player: &Player,
        mut f: F,
    ) {
        for tracked in self.tracking_snapshot(|tracked| tracked.is_seen_by(&player.gameprofile.id))
        {
            f(&tracked.entity);
        }
    }

    fn tracking_snapshot(
        &self,
        include: impl Fn(&TrackedEntity) -> bool,
    ) -> Vec<Arc<TrackedEntity>> {
        // Packet callbacks can remove entities. Release every map guard before dispatch.
        self.entity_map
            .iter()
            .filter(|entry| include(entry.value()))
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn add_entity(&self, entity: &Arc<dyn EntityBase>, world: &World) {
        self.add_entity_if(entity, world, || true);
    }

    pub(in crate::world) fn add_entity_if(
        &self,
        entity: &Arc<dyn EntityBase>,
        world: &World,
        current: impl FnOnce() -> bool,
    ) {
        let base = entity.get_entity();
        let entity_type = base.entity_type;
        let range = entity_type.client_tracking_range;
        if range == 0 {
            return;
        }
        let update_interval = entity_type.update_interval;
        let track_deltas = entity_type.track_deltas;
        let entity_id = base.entity_id;

        let tracked = match self.entity_map.entry(entity_id) {
            dashmap::mapref::entry::Entry::Occupied(_) => return,
            dashmap::mapref::entry::Entry::Vacant(entry) => {
                // World removal marks the actor before removing this map entry.
                if base.is_removed() || !current() {
                    return;
                }
                let tracked = Arc::new(TrackedEntity::new(
                    entity.clone(),
                    range,
                    update_interval,
                    track_deltas,
                ));
                entry.insert(tracked.clone());
                tracked
            }
        };
        self.invalidate_groups();

        let players = world.players.load();
        tracked.update_players(players.as_ref(), world);
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player_arc: &Arc<Player>, world: &World) {
        let entity_id = player_arc.get_entity().entity_id;
        for tracked in self.tracking_snapshot(|tracked| tracked.entity_id != entity_id) {
            tracked.update_player(player_arc, world);
        }
    }

    /// Vanilla `PlayerList.respawn` -> viewers drop the dead entity, then spawn it fresh.
    pub fn respawn_entity(&self, entity: &Arc<dyn EntityBase>, world: &World) {
        if let Some((_, tracked)) = self.entity_map.remove(&entity.get_entity().entity_id) {
            self.invalidate_groups();
            tracked.broadcast_removed(world);
        }
        self.add_entity(entity, world);
    }

    /// Vanilla `PlayerList.respawn` recreates the player -> forget and re-pair it as a viewer.
    pub fn repair_respawned_player(&self, player: &Arc<Player>, world: &World) {
        let entity_id = player.get_entity().entity_id;
        for tracked in self.tracking_snapshot(|tracked| tracked.entity_id != entity_id) {
            tracked.forget_player(player);
            tracked.update_player(player, world);
        }
    }

    /// Pairs entities in chunks whose packet was just queued for `player`.
    pub fn update_player_chunks(
        &self,
        player: &Arc<Player>,
        world: &World,
        chunks: &[Vector2<i32>],
    ) {
        if chunks.is_empty() {
            return;
        }
        let chunks: FxHashSet<_> = chunks.iter().copied().collect();
        let entity_id = player.get_entity().entity_id;
        for tracked in self.tracking_snapshot(|tracked| {
            tracked.entity_id != entity_id
                && chunks.contains(&tracked.entity.get_entity().chunk_pos.load())
        }) {
            tracked.update_player(player, world);
        }
    }

    pub fn remove_entity(&self, entity: &dyn EntityBase, world: &World) {
        let entity_id = entity.get_entity().entity_id;
        if let Some(player) = entity.get_player() {
            for tracked in
                self.tracking_snapshot(|tracked| tracked.is_seen_by(&player.gameprofile.id))
            {
                tracked.remove_player(player);
            }
        }

        if let Some((_, tracked)) = self.entity_map.remove(&entity_id) {
            self.invalidate_groups();
            tracked.broadcast_removed(world);
        }
    }

    pub fn update_player_position(&self, player: &Arc<Player>, _world: &World) {
        let player_id = player.get_entity().entity_id;
        if let Some(tracked) = self.entity_map.get(&player_id) {
            tracked.pos_dirty.store(true, Relaxed);
        }
    }

    pub fn update_entity_position(&self, entity: &dyn EntityBase, world: &World) {
        if let Some(tracked) = self.get_tracked_entity(entity.get_entity().entity_id) {
            let new_pos = chunk_section_from_pos(&entity.get_entity().block_pos.load());
            tracked.last_section_pos.store(new_pos);
            let players = world.players.load();
            tracked.update_players(players.as_ref(), world);
        }
    }

    // Drain once per tick. Repeated role changes can schedule another pass,
    // but callbacks never run under the queue lock.
    fn repair_live_links(&self, world: &World) {
        let pending = std::mem::take(
            &mut *self
                .pending_links
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for link in pending {
            let Some(viewer) = world.get_player_by_id(link.viewer) else {
                continue;
            };
            let Some(client) = viewer.client.bedrock() else {
                continue;
            };
            let Some(carrier) = self.get_tracked_entity(link.vehicle) else {
                continue;
            };
            let vehicle = carrier.entity.get_entity();
            let Some(recipient) = carrier.tracking_viewer(&viewer) else {
                continue;
            };
            let mut endpoints = vec![(carrier.as_ref(), recipient.session())];
            let rider;
            if link.rider != link.viewer {
                rider = self.get_tracked_entity(link.rider);
                let Some(tracked) = rider.as_deref() else {
                    continue;
                };
                let Some(session) = tracked.viewer_session(&viewer) else {
                    continue;
                };
                endpoints.push((tracked, session));
                endpoints.sort_unstable_by_key(|(tracked, _)| tracked.entity_id);
            }
            let eligible = || {
                let chunk = vehicle.chunk_pos.load();
                !vehicle.is_removed()
                    && std::ptr::eq(viewer.world().as_ref(), world)
                    && world
                        .get_player_by_id(link.viewer)
                        .is_some_and(|current| Arc::ptr_eq(&current, &viewer))
                    && viewer
                        .watched_section
                        .load()
                        .is_within_distance(chunk.x, chunk.y)
            };
            if !eligible() {
                continue;
            }
            let passengers = vehicle
                .passengers
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(role) = link.role(&passengers) else {
                continue;
            };
            drop(passengers);
            let packet = vehicle.bedrock_passenger_link(link.rider, role, false);
            TrackedEntity::send_live_link(
                client,
                &recipient,
                vehicle,
                &packet,
                Some(&link),
                || {
                    if !eligible() {
                        return None;
                    }
                    let passengers = vehicle
                        .passengers
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let sessions = carrier.lock_passenger_viewers(
                        world,
                        &viewer,
                        link.vehicle,
                        &endpoints,
                        Some(link.rider),
                        &Cell::new(false),
                    )?;
                    Some((sessions, passengers))
                },
            );
        }
    }

    fn repair_vehicle_links(&self, world: &World) {
        self.repair_live_links(world);
        while let Some(rider) = {
            let mut interrupted = self
                .interrupted_unlinks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            interrupted.pop()
        } {
            UnlinkDispatch {
                tracker: self,
                rider,
                active: true,
            }
            .drain();
        }
    }

    fn invalidate_groups(&self) {
        *self.groups.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Returns `None` if an entity has no published region or the region map
    /// changes while the tracker is building the lists.
    pub(in crate::world) fn tracking_groups(&self, world: &World) -> Option<Arc<TrackingGroups>> {
        self.repair_vehicle_links(world);
        let mut cache = self.groups.lock().unwrap_or_else(PoisonError::into_inner);
        let directory = world.regions();
        let revision = directory.revision();
        if let Some(groups) = &*cache
            && groups.revision == revision
        {
            return Some(groups.clone());
        }
        let mut groups = FxHashMap::default();
        for entry in &self.entity_map {
            let member = entry.entity.get_entity().region_member();
            let route = directory.published_region_for_member(member)?;
            groups
                .entry(route)
                .or_insert_with(Vec::new)
                .push(entry.value().clone());
        }
        let regions = groups
            .into_iter()
            .map(|(route, entities)| {
                Some(TrackingRegion {
                    scheduler: directory.scheduler(route).ok()?,
                    entities,
                })
            })
            .collect::<Option<_>>()?;
        if revision != directory.revision() {
            return None;
        }
        let groups = Arc::new(TrackingGroups { revision, regions });
        *cache = Some(groups.clone());
        Some(groups)
    }

    /// Updates regions with no viewers and returns the batches still waiting
    /// for a region or a visibility check.
    ///
    /// `Ok(None)` means the tracker could not group the entities. No updates
    /// have run, so the caller can process the whole list together.
    pub(in crate::world) fn update_regions(
        &self,
        world: &World,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Result<Option<Vec<TrackingBatch>>, SchedulerError> {
        let Some(groups) = self.tracking_groups(world) else {
            return Ok(None);
        };
        let players = world.ticking_players(deferred);
        let watched: FxHashSet<_> = players
            .iter()
            .flat_map(|player| {
                let (min, max) = watched_chunk_bounds(player);
                world.regions().routes_in_area(min, max)
            })
            .collect();
        let pending: Vec<_> = groups
            .regions
            .par_iter()
            .map(|region| {
                if deferred.contains(region.scheduler.route()) {
                    return Ok(None);
                }
                if watched.contains(&region.scheduler.route()) {
                    return Ok(Some(region));
                }
                let done = region.scheduler.owner().try_run(|_| {
                    if groups.revision != world.regions().revision() || !region.unwatched() {
                        return false;
                    }
                    region.update_unwatched(world);
                    true
                });
                match done {
                    Ok(Some(true)) => Ok(None),
                    Ok(_) | Err(SchedulerError::Stopped) => Ok(Some(region)),
                    Err(error) => Err(error),
                }
            })
            .collect::<Result<_, _>>()?;
        let mut batches = Vec::new();
        for region in pending.into_iter().flatten() {
            batches.push(TrackingBatch {
                players: Vec::new(),
                entities: region.entities.clone(),
            });
        }
        batches.extend(players.iter().map(|player| TrackingBatch {
            players: vec![player.clone()],
            entities: Vec::new(),
        }));
        Ok(Some(batches))
    }

    pub fn update_all(&self, world: &World) {
        self.update_all_except(world, &pumpkin_world::region::DeferredRegions::default());
    }

    pub(in crate::world) fn update_all_except(
        &self,
        world: &World,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) {
        self.repair_vehicle_links(world);
        Self::update_tracked(
            world,
            &self.tracking_snapshot(|tracked| {
                deferred.is_empty()
                    || !deferred.contains_chunk(tracked.entity.get_entity().chunk_pos.load())
            }),
            &world.players.load(),
        );
    }

    fn update_tracked(
        world: &World,
        tracked_entities: &[Arc<TrackedEntity>],
        players: &[Arc<Player>],
    ) {
        let regional = RegionContext::current().is_some();
        let all_snapshots: Vec<PlayerViewSnapshot<'_>> = players
            .iter()
            .map(|player| {
                let entity = player.get_entity();
                PlayerViewSnapshot {
                    player,
                    entity_id: entity.entity_id,
                    pos: entity.pos.load(),
                    watched: player.watched_section.load(),
                    view_distance: get_view_distance(player).get() as i32,
                }
            })
            .collect();

        let mut entity_moved = vec![false; tracked_entities.len()];
        let update_position = |(tracked, moved_slot): (&Arc<TrackedEntity>, &mut bool)| {
            tracked.flush_pairing_equipment();
            tracked.flush_pairing_effects();
            tracked.flush_pairing_passengers();
            let new_pos = chunk_section_from_pos(&tracked.entity.get_entity().block_pos.load());
            let old_pos = tracked.last_section_pos.load();
            let section_changed = old_pos != new_pos;
            let sub_section_moved = tracked.pos_dirty.swap(false, Relaxed);
            if !section_changed && !sub_section_moved {
                None
            } else {
                *moved_slot = true;
                let chunk_changed = old_pos.x != new_pos.x || old_pos.z != new_pos.z;
                tracked.update_players_from_snapshots(&all_snapshots, chunk_changed);
                if section_changed {
                    tracked.last_section_pos.store(new_pos);
                }
                tracked.entity.get_player().map(|_| tracked.entity_id)
            }
        };
        // Pairing can invoke plugins. Keep callbacks in the current region
        // on the same worker so they run in order.
        let moved_player_ids: FxHashSet<i32> = if regional {
            tracked_entities
                .iter()
                .zip(entity_moved.iter_mut())
                .filter_map(update_position)
                .collect()
        } else {
            tracked_entities
                .par_iter()
                .zip(entity_moved.par_iter_mut())
                .filter_map(|entry| RegionContext::with_optional(None, || update_position(entry)))
                .collect()
        };

        if !moved_player_ids.is_empty() {
            let moved_snapshots: Vec<PlayerViewSnapshot<'_>> = all_snapshots
                .iter()
                .copied()
                .filter(|snap| moved_player_ids.contains(&snap.entity_id))
                .collect();
            let update_player = |(tracked, &moved): (&Arc<TrackedEntity>, &bool)| {
                if !moved {
                    tracked.update_players_from_snapshots(&moved_snapshots, false);
                }
            };
            if regional {
                tracked_entities
                    .iter()
                    .zip(entity_moved.iter())
                    .for_each(update_player);
            } else {
                tracked_entities
                    .par_iter()
                    .zip(entity_moved.par_iter())
                    .for_each(|entry| RegionContext::with_optional(None, || update_player(entry)));
            }
        }

        let send_changes = |tracked: &Arc<TrackedEntity>| {
            tracked
                .entity
                .get_entity()
                .flush_bedrock_flags(tracked.entity.as_ref());
            if tracked.entity.get_player().is_none() {
                tracked.send_changes(world);
            } else if tracked.entity.get_entity().synched_data.is_dirty() {
                tracked.entity.get_entity().send_dirty_entity_data();
            }
        };
        if regional {
            tracked_entities.iter().for_each(send_changes);
        } else {
            tracked_entities.par_iter().for_each(|tracked| {
                RegionContext::with_optional(None, || send_changes(tracked));
            });
        }
    }
}

#[cfg(test)]
mod player_motion_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entity::ai::test_support::{java_sound_recipient, server},
        plugin::{BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent},
        server::Server,
    };
    use pumpkin_data::{
        data_component_impl::EquipmentSlot, dimension::Dimension, item::Item, item_stack::ItemStack,
    };
    use pumpkin_protocol::ServerPacket;
    use pumpkin_protocol::java::{
        client::play::{CBundleDelimiter, CEntityStatus, CKeepAlive, CSpawnEntity},
        packet_decoder::TCPNetworkDecoder,
    };
    use std::time::Duration;
    use tokio::io::BufReader;

    #[test]
    fn relative_steps_share_rounded_endpoints_and_respect_packet_limits() {
        let point = |x: f64| Vector3::new(x, -x, 0.0);
        assert_eq!(
            packed_delta(point(0.0), point(0.1)),
            Some(Vector3::new(410, -410, 0))
        );
        assert_eq!(
            packed_delta(point(0.1), point(0.2)),
            Some(Vector3::new(409, -409, 0))
        );
        assert_eq!(
            packed_delta(point(0.0), point(0.5 / 4096.0)),
            Some(Vector3::new(1, 0, 0))
        );
        assert_eq!(packed_delta(point(0.0), point(7.999_99)), None);
    }

    // The writer emits event extras before processing a replacement pairing.
    // The handler may enqueue that pairing behind the first marker.
    async fn drain_pairing(viewer: &Player) -> Result<(), Box<dyn std::error::Error>> {
        let client = viewer.client.java().ok_or("Expected a Java client")?;
        for _ in 0..2 {
            let marker = client.serialize_packet(&CKeepAlive::new(71))?;
            assert!(
                tokio::time::timeout(Duration::from_secs(5), client.wait_for_packet(marker))
                    .await?
            );
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_metadata_observer_can_remove_its_pairing_before_enqueue()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::vehicle::boat::BoatEntity;

        struct Unpair(Arc<TrackedEntity>, AtomicBool);
        impl EventRwHandler<PacketSentEvent> for Unpair {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CSetActorData::PACKET_ID {
                        // Fail rather than deadlocking the test if dispatch holds the read lock.
                        assert!(self.0.seen_by.try_write().is_ok());
                        self.0.remove_player(&event.player);
                        self.1.store(true, Relaxed);
                    }
                })
            }
        }
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, mut packets) =
            crate::world::vehicle_tests::bedrock_rider(&server, &world, "Viewer").await?;
        let client = viewer.client.bedrock().ok_or("Bedrock")?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            viewer.get_entity().pos.load(),
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let tracked = world
            .entity_tracker
            .get_tracked_entity(boat.get_entity().entity_id)
            .ok_or("boat tracker")?;
        tracked.add_pairing(&viewer);
        assert!(tracked.has_bedrock_watchers());
        while packets.try_recv().is_ok() {}
        let observer = Arc::new(Unpair(tracked.clone(), AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking(observer.clone(), EventPriority::Normal, None);
        boat.get_entity()
            .send_bedrock_actor_data(&SyncedActorDataList::new());
        client.clear_player();
        assert!(observer.1.load(Relaxed));
        assert!(!tracked.has_bedrock_watchers());
        while let Ok(packet) = packets.try_recv() {
            assert_ne!(
                VarUInt::read(&mut packet.data.as_ref())?.0 as i32,
                CSetActorData::PACKET_ID
            );
        }
        crate::world::vehicle_tests::shutdown_vehicle_world(&world).await;
    }

    #[tokio::test]
    async fn a_deferred_viewer_loses_sight_of_a_moving_entity()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Viewer")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4., 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        let tracked = world
            .entity_tracker
            .get_tracked_entity(cow.get_entity().entity_id)
            .ok_or("Missing cow tracker")?;
        tracked.insert_viewer(&player).ok_or("Missing viewer")?;
        player.get_entity().velocity_dirty.store(true, Relaxed);
        cow.get_entity().set_pos(Vector3::new(4104., 64., 8.));
        world.maintain_regions().await?;

        let batch = TrackingBatch {
            players: Vec::new(),
            entities: vec![tracked.clone()],
        };
        let routes = batch.routes(&world).ok_or("Missing tracking regions")?;
        assert_eq!(routes.len(), 2);
        let pending = world
            .run_region_groups(vec![(routes, batch)], |world, _, batches| {
                TrackingBatch::apply(world, batches);
                Ok(Vec::new())
            })
            .await?;
        assert!(pending.is_empty());
        assert!(!tracked.is_seen_by(&player.gameprofile.id));
        assert!(player.get_entity().velocity_dirty.load(Relaxed));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unwatched_arrival_pairs_with_a_stationary_viewer_in_another_batch()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Destination")?;
        let destination = Vector2::new(0, 0);
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        player.watched_section.store(Cylindrical::new(
            destination,
            std::num::NonZeroU8::new(4).unwrap(),
        ));
        player
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(destination);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4104., 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        world.maintain_regions().await?;
        let tracked = world
            .entity_tracker
            .get_tracked_entity(cow.get_entity().entity_id)
            .ok_or("missing tracker")?;
        let route = world.published_member_route(cow.get_entity().region_member())?;
        let group = TrackingRegion {
            scheduler: world.regions().scheduler(route)?,
            entities: vec![tracked.clone()],
        };
        assert!(group.unwatched());
        cow.get_entity().set_pos(Vector3::new(4., 64., 8.));
        assert!(!group.unwatched());
        player.get_entity().velocity_dirty.store(true, Relaxed);
        let batch = TrackingBatch {
            players: Vec::new(),
            entities: group.entities,
        };
        let routes = batch.routes(&world).ok_or("missing owner")?;
        assert!(
            routes.contains(&world.published_member_route(player.get_entity().region_member())?)
        );
        world
            .run_region_groups(vec![(routes, batch)], |world, _, batches| {
                TrackingBatch::apply(world, batches);
                Ok(Vec::new())
            })
            .await?;
        assert!(tracked.is_seen_by(&player.gameprofile.id));
        assert!(player.get_entity().velocity_dirty.load(Relaxed));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn tracking_retries_only_busy_regions_and_drops_removed_entities()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        let cows = chunks.map(|chunk| {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(f64::from(chunk.x * 16 + 4), 64.0, 8.0),
                &EntityType::COW,
            ));
            assert!(world.add_entity_silent(cow.clone()));
            cow
        });
        world.level.maintain_regions_for(chunks).await?;
        let tracker = &world.entity_tracker;
        let tracked = cows.each_ref().map(|cow| {
            tracker
                .get_tracked_entity(cow.get_entity().entity_id)
                .unwrap()
        });
        let owner = world
            .regions()
            .owner(world.regions().region_at(chunks[1]).unwrap())?;
        let held = owner.begin(owner.route()).await?;
        let pending = tracker
            .update_regions(&world, &pumpkin_world::region::DeferredRegions::default())?
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(tracked[0].tick_count.load(Relaxed), 1);
        assert_eq!(tracked[1].tick_count.load(Relaxed), 0);
        drop(held);
        owner
            .try_run(|_| TrackingBatch::apply(&world, pending))?
            .unwrap();
        assert_eq!(tracked[0].tick_count.load(Relaxed), 1);
        assert_eq!(tracked[1].tick_count.load(Relaxed), 1);
        world.remove_entity(cows[1].as_ref());
        world.maintain_regions().await?;
        assert!(
            tracker
                .update_regions(&world, &pumpkin_world::region::DeferredRegions::default())?
                .unwrap()
                .is_empty()
        );
        assert_eq!(tracked[0].tick_count.load(Relaxed), 2);
        assert_eq!(tracked[1].tick_count.load(Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn stale_tracking_drops_only_the_departing_actors_movement()
    -> Result<(), Box<dyn std::error::Error>> {
        let movement = |id| {
            JavaClient::encode_packet(&CUpdateEntityPos::new(
                VarInt(id),
                Vector3::new(1, 0, 0),
                false,
            ))
        };
        let other = movement(301)?;
        assert!(TrackedEntity::filter_java_pairing_extra(300, movement(300)?).is_none());
        assert_eq!(
            TrackedEntity::filter_java_pairing_extra(300, other.clone()),
            Some(other)
        );
        Ok(())
    }

    #[test]
    fn dismount_changes_the_remaining_riders_role() {
        let role = |ids: &[i32]| TrackedEntity::rider_role(ids.iter().copied(), 2);
        assert_eq!(role(&[1, 2]), Some(2));
        assert_eq!(role(&[2]), Some(1));
        assert_eq!(role(&[1]), None);

        for (observed, expected) in [
            (None, &[2][..]),
            (Some((2, true)), &[2]),
            (Some((1, false)), &[2]),
            (Some((1, true)), &[2, 1]),
        ] {
            let mut attempts = Vec::new();
            TrackedEntity::send_rider_role(2, |sent| {
                attempts.push(sent);
                // Even if the role changes back, there is no third attempt.
                if sent == 2 { observed } else { Some((2, true)) }
            });
            assert_eq!(attempts, expected);
        }

        // SetActorLink header followed by signed VarLong IDs and the link type.
        let update = BedrockUpdate::Link {
            vehicle: 3,
            rider: 2,
            keep_unlinks: true,
            replacement_role: role(&[2]),
        };
        let id = pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID as u8;
        assert!(update.overlaps(3, &[id, 6, 4, 2]));
        assert!(!update.overlaps(3, &[id, 6, 4, 1]));
        assert!(!update.overlaps(3, &[id, 6, 4, 0]));
        assert!(!update.overlaps(3, &[id, 6, 2, 1]));
    }

    #[tokio::test]
    async fn temporary_list_cleanup_filters_extras_when_tracking_or_ownership_expires()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::bedrock::{BedrockClient, TemporaryListEntries};
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (target, _peer) = java_sound_recipient(&server, &world, "ListedPlayer")?;
        target.tab_list_listed.store(false, Relaxed);
        let tracked = TrackedEntity::new(target.clone(), 64, 1, true);
        let (player, _viewer_peer) = java_sound_recipient(&server, &world, "ListViewer")?;
        let viewer = tracked.insert_viewer(&player).ok_or("Missing viewer")?;
        let uuid = target.gameprofile.id;
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let entries = TemporaryListEntries::new([(uuid, owner)].into());
        let delta = |id| -> std::io::Result<Bytes> {
            let mut data = Vec::new();
            BedrockClient::write_raw_packet(
                &CMoveActorDelta::new(
                    VarULong(id),
                    MOVE_ACTOR_DELTA_FLAG_HAS_X,
                    1.,
                    0.,
                    0.,
                    0,
                    0,
                    0,
                ),
                &mut data,
            )?;
            Ok(data.into())
        };
        let actor = delta(tracked.entity_id as u64)?;
        let marker = delta(player.get_entity().entity_id as u64)?;
        let cleanup = |current, extras: &mut Vec<Bytes>| {
            tracked
                .validate_list_cleanup(&viewer, &target, &token, &entries, current, extras)
                .0
        };
        let mut translated = vec![actor, marker.clone()];
        assert!(cleanup(false, &mut translated));
        assert_eq!(translated.len(), 2);
        tracked.forget_player(&player);
        let mut hand = Vec::new();
        BedrockClient::write_raw_packet(
            &target
                .living_entity
                .bedrock_hand_packet(ItemStack::EMPTY, 0),
            &mut hand,
        )?;
        let mut extras = translated.clone();
        extras.push(hand.into());
        assert!(cleanup(true, &mut extras));
        assert_eq!(extras.as_slice(), std::slice::from_ref(&marker));
        assert!(cleanup(false, &mut translated));
        assert!(translated.is_empty());
        entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(uuid, Arc::new(()));
        let encode = |list: &CPlayerList| -> std::io::Result<Bytes> {
            let mut raw = Vec::new();
            BedrockClient::write_raw_packet(list, &mut raw)?;
            Ok(raw.into())
        };
        let mut batch = player.bedrock_player_list();
        batch.entries.extend(target.bedrock_player_list().entries);
        let add = encode(&batch)?;
        assert!(TrackedEntity::player_list_entry(
            &add,
            uuid,
            CPlayerList::ACTION_ADD
        ));
        assert_eq!(
            TrackedEntity::without_list_entry(add, uuid, CPlayerList::ACTION_ADD),
            Some(encode(&player.bedrock_player_list())?)
        );
        batch.action = CPlayerList::ACTION_REMOVE;
        extras.push(encode(&batch)?);
        assert!(!cleanup(true, &mut extras));
        batch.entries.pop();
        assert_eq!(extras, [marker, encode(&batch)?]);
        assert!(!cleanup(false, &mut extras));
        assert!(extras.is_empty());
        server.shutdown().await;
        Ok(())
    }

    struct RepairViewer {
        tracked: Arc<TrackedEntity>,
        viewer: Uuid,
        with_extras: Uuid,
        replacing_motion: Uuid,
        repair_on: i32,
        saw_power: AtomicBool,
        repaired: AtomicBool,
        replaced_motion: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for RepairViewer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let version = CURRENT_MC_VERSION;
                if event.payload.as_ref().get_var_int().ok() != Some(VarInt(self.tracked.entity_id))
                {
                    return;
                }
                if event.packet_id == CEntityVelocity::to_id(version)
                    && event.player.gameprofile.id == self.replacing_motion
                    && !self.replaced_motion.swap(true, Relaxed)
                {
                    event.cancelled = true;
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                    return;
                }
                if event.player.gameprofile.id == self.with_extras
                    && [
                        CEntityVelocity::to_id(version),
                        CProjectilePower::to_id(version),
                    ]
                    .contains(&event.packet_id)
                {
                    event.extra_packets.push((
                        CKeepAlive::to_id(version),
                        Bytes::copy_from_slice(&72i64.to_be_bytes()),
                    ));
                }
                if event.player.gameprofile.id != self.viewer {
                    return;
                }
                if event.packet_id == CProjectilePower::to_id(version) {
                    self.saw_power.store(true, Relaxed);
                }
                if event.packet_id != self.repair_on || self.repaired.swap(true, Relaxed) {
                    return;
                }
                self.tracked.forget_player(&event.player);
                self.tracked.add_pairing(&event.player);
                event.extra_packets.extend([
                    (event.packet_id, event.payload.clone()),
                    (
                        CKeepAlive::to_id(version),
                        Bytes::copy_from_slice(&72i64.to_be_bytes()),
                    ),
                ]);
            })
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ChargePacket {
        Spawn(i32),
        Motion,
        Power,
        Bundle,
        Unrelated,
    }

    async fn read_charge_packets(
        viewer: &Player,
        peer: tokio::io::DuplexStream,
        entity_id: i32,
    ) -> Result<Vec<ChargePacket>, Box<dyn std::error::Error>> {
        use ChargePacket::{Bundle, Motion, Power, Spawn, Unrelated};

        let client = viewer.client.java().ok_or("Expected a Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let version = CURRENT_MC_VERSION;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut packets = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                let mut payload = packet.payload.as_ref();
                let id = packet.id;
                if id == CKeepAlive::to_id(version) {
                    let marker = payload.get_i64_be()?;
                    if marker == 71 {
                        continue;
                    }
                    if marker == 73 {
                        return Ok::<_, Box<dyn std::error::Error>>(packets);
                    }
                    assert_eq!(marker, 72);
                    packets.push(Unrelated);
                } else if id == CBundleDelimiter::to_id(version) {
                    assert!(payload.is_empty());
                    packets.push(Bundle);
                } else if id == CSpawnEntity::to_id(version) {
                    let spawn = CSpawnEntity::read_packet_data(payload, &version)?;
                    if spawn.entity_id.0 == entity_id {
                        packets.push(Spawn(spawn.data.0));
                    }
                } else if id == CEntityVelocity::to_id(version)
                    && payload.get_var_int()?.0 == entity_id
                {
                    packets.push(Motion);
                } else if id == CProjectilePower::to_id(version)
                    && payload.get_var_int()?.0 == entity_id
                {
                    assert_eq!(payload.get_f64_be()?.to_bits(), 0.1f64.to_bits());
                    assert!(payload.is_empty());
                    packets.push(Power);
                }
            }
        })
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deflected_breeze_charge_sends_current_owner_and_guarded_power()
    -> Result<(), Box<dyn std::error::Error>> {
        check_deflection(CProjectilePower::to_id(CURRENT_MC_VERSION)).await?;
        check_deflection(CEntityVelocity::to_id(CURRENT_MC_VERSION)).await
    }

    async fn check_deflection(repair_on: i32) -> Result<(), Box<dyn std::error::Error>> {
        use ChargePacket::{Bundle, Motion, Power, Spawn, Unrelated};

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (attacker, attacker_peer) = java_sound_recipient(&server, &world, "Deflector")?;
        let (repaired, repaired_peer) = java_sound_recipient(&server, &world, "ReturningViewer")?;
        let pos = attacker.get_entity().pos.load();
        let shooter =
            crate::entity::r#type::from_type(&EntityType::BREEZE, pos, &world, Uuid::new_v4());
        let charge = crate::entity::r#type::from_type(
            &EntityType::BREEZE_WIND_CHARGE,
            pos,
            &world,
            Uuid::new_v4(),
        );
        let owner = charge
            .get_projectile_owner()
            .ok_or("Expected a projectile owner")?;
        owner.set_uuid(Some(shooter.get_entity().entity_uuid));
        assert!(world.add_entity_silent(shooter.clone()));
        assert!(world.add_entity_silent(charge.clone()));
        let entity = charge.get_entity();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Expected a tracker for the Breeze charge")?;
        tracked.add_pairing(&attacker);
        tracked.add_pairing(&repaired);

        assert_eq!(
            charge.projectile_acceleration_power().map(f64::to_bits),
            Some(0.0f64.to_bits())
        );
        attacker.attack(&charge);
        assert_eq!(owner.uuid(), Some(attacker.gameprofile.id));

        let (late, late_peer) = java_sound_recipient(&server, &world, "LateViewer")?;
        tracked.add_pairing(&late);
        let observer = Arc::new(RepairViewer {
            tracked: tracked.clone(),
            viewer: repaired.gameprofile.id,
            with_extras: attacker.gameprofile.id,
            replacing_motion: late.gameprofile.id,
            repair_on,
            saw_power: AtomicBool::new(false),
            repaired: AtomicBool::new(false),
            replaced_motion: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(observer.clone(), EventPriority::Normal, None);
        tracked.send_changes(&world);
        drain_pairing(&repaired).await?;
        drain_pairing(&late).await?;
        assert!(observer.repaired.load(Relaxed));
        assert_eq!(
            observer.saw_power.load(Relaxed),
            repair_on == CProjectilePower::to_id(CURRENT_MC_VERSION)
        );
        assert!(observer.replaced_motion.load(Relaxed));
        assert!(tracked.is_seen_by(&repaired.gameprofile.id));

        // Drive the next motion synchronization without attacking again.
        entity.velocity.store(entity.velocity.load() * 1.1);
        entity.velocity_dirty.store(true, Relaxed);
        tracked.send_changes(&world);

        let initial_owner = shooter.get_entity().entity_id;
        let new_owner = attacker.get_entity().entity_id;
        let update = [Bundle, Motion, Power, Bundle];
        let extras = [Bundle, Motion, Unrelated, Power, Bundle, Unrelated];
        for (viewer, peer, mut expected, updates) in [
            (
                attacker,
                attacker_peer,
                vec![Spawn(initial_owner)],
                extras.repeat(2),
            ),
            (
                repaired,
                repaired_peer,
                vec![Spawn(initial_owner), Unrelated, Spawn(new_owner), Motion],
                update.to_vec(),
            ),
            (
                late,
                late_peer,
                vec![Spawn(new_owner), Motion, Motion, Power],
                update.to_vec(),
            ),
        ] {
            let packets = read_charge_packets(&viewer, peer, entity.entity_id).await?;
            expected.extend(updates);
            assert_eq!(packets, expected);
        }
        server.shutdown().await;
        Ok(())
    }

    struct ChangePairingDuringSpawnAndRemoval {
        tracked: Arc<TrackedEntity>,
        skipped_spawn: AtomicBool,
        repaired_equipment: AtomicBool,
        repaired_removal: AtomicBool,
        cancel_removal: AtomicBool,
        stall_removal: AtomicBool,
        entered: tokio::sync::Notify,
        resume: tokio::sync::Notify,
    }

    impl ChangePairingDuringSpawnAndRemoval {
        fn register(server: &Server, tracked: Arc<TrackedEntity>) -> Arc<Self> {
            let observer = Arc::new(Self {
                tracked,
                skipped_spawn: AtomicBool::new(false),
                repaired_equipment: AtomicBool::new(false),
                repaired_removal: AtomicBool::new(false),
                cancel_removal: AtomicBool::new(false),
                stall_removal: AtomicBool::new(false),
                entered: tokio::sync::Notify::new(),
                resume: tokio::sync::Notify::new(),
            });
            server
                .plugin_manager
                .register_blocking(observer.clone(), EventPriority::Normal, None);
            observer
        }
    }

    impl EventRwHandler<PacketSentEvent> for ChangePairingDuringSpawnAndRemoval {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let version = CURRENT_MC_VERSION;
                let mut payload = event.payload.as_ref();
                let actor = Some(VarInt(self.tracked.entity_id));
                if event.packet_id == CKeepAlive::to_id(version)
                    && event.payload.as_ref() == 74i64.to_be_bytes()
                {
                    self.entered.notify_one();
                    self.resume.notified().await;
                    event.cancelled = true;
                    return;
                }
                if event.packet_id == CSpawnEntity::to_id(version)
                    && payload.get_var_int().ok() == actor
                    && !self.skipped_spawn.swap(true, Relaxed)
                {
                    self.tracked.forget_player(&event.player);
                } else if event.packet_id == CSetEquipment::to_id(version)
                    && payload.get_var_int().ok() == actor
                    && !self.repaired_equipment.swap(true, Relaxed)
                {
                    self.tracked.forget_player(&event.player);
                    self.tracked.add_pairing(&event.player);
                } else if event.packet_id == CRemoveEntities::to_id(version)
                    && payload.get_var_int().ok() == Some(VarInt(1))
                    && payload.get_var_int().ok() == actor
                {
                    if self.stall_removal.swap(false, Relaxed) {
                        self.entered.notify_one();
                        self.resume.notified().await;
                        return;
                    }
                    if self.cancel_removal.swap(false, Relaxed) {
                        event.cancelled = true;
                    } else if !self.repaired_removal.swap(true, Relaxed) {
                        self.tracked.add_pairing(&event.player);
                    } else {
                        return;
                    }
                } else {
                    return;
                }
                if event.packet_id != CRemoveEntities::to_id(version) {
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                }
                event.extra_packets.push((
                    CKeepAlive::to_id(version),
                    Bytes::copy_from_slice(&72i64.to_be_bytes()),
                ));
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stale_spawn_filters_extras_and_queued_removal_precedes_repair()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (viewer, peer) = java_sound_recipient(&server, &world, "PairingViewer")?;
        let client = viewer.client.java().ok_or("Expected a Java client")?;
        let mob = crate::entity::r#type::from_type(
            &EntityType::ZOMBIE,
            viewer.get_entity().pos.load(),
            &world,
            Uuid::new_v4(),
        );
        let slot = EquipmentSlot::MAIN_HAND;
        mob.get_living_entity()
            .ok_or("Expected a living entity")?
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .equipment
            .insert(slot, ItemStack::new(1, &Item::IRON_SWORD));
        let entity = mob.get_entity();
        assert!(world.add_entity_silent(mob.clone()));
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Expected a tracker for the mob")?;
        let viewer_id = viewer.gameprofile.id;
        assert!(!tracked.is_seen_by(&viewer_id));

        let observer = ChangePairingDuringSpawnAndRemoval::register(&server, tracked.clone());

        tracked.add_pairing(&viewer);
        drain_pairing(&viewer).await?;
        assert!(observer.skipped_spawn.load(Relaxed));
        assert!(!tracked.is_seen_by(&viewer_id));
        tracked.add_pairing(&viewer);
        drain_pairing(&viewer).await?;
        assert!(observer.repaired_equipment.load(Relaxed));
        assert!(tracked.is_seen_by(&viewer_id));
        tracked.remove_player(&viewer);
        drain_pairing(&viewer).await?;
        assert!(observer.repaired_removal.load(Relaxed));
        assert!(tracked.is_seen_by(&viewer_id));
        // Re-pair before the writer starts the removal, first on the same tracker,
        // then on a replacement tracker as in same-dimension respawn.
        for respawn in [false, true] {
            assert!(client.try_send_packet(&CKeepAlive::new(74)));
            tokio::time::timeout(Duration::from_secs(5), observer.entered.notified()).await?;
            if respawn {
                world.entity_tracker.respawn_entity(&mob, &world);
            } else {
                tracked.remove_player(&viewer);
            }
            let current = world
                .entity_tracker
                .get_tracked_entity(entity.entity_id)
                .ok_or("Expected the current tracker")?;
            assert_eq!(Arc::ptr_eq(&tracked, &current), !respawn);
            current.add_pairing(&viewer);
            assert!(current.is_seen_by(&viewer_id));
            observer.resume.notify_one();
            drain_pairing(&viewer).await?;
        }
        let replacement = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Expected a replacement tracker")?;
        observer.stall_removal.store(true, Relaxed);
        replacement.remove_player(&viewer);
        tokio::time::timeout(Duration::from_secs(5), observer.entered.notified()).await?;
        world.entity_tracker.respawn_entity(&mob, &world);
        let fresh = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Expected a fresh tracker during the removal event")?;
        fresh.add_pairing(&viewer);
        assert!(fresh.is_seen_by(&viewer_id));
        observer.resume.notify_one();
        drain_pairing(&viewer).await?;
        observer.cancel_removal.store(true, Relaxed);
        fresh.remove_player(&viewer);
        // The entity can disappear before the writer reaches its spawn and final event.
        assert!(client.try_send_packet(&CKeepAlive::new(74)));
        tokio::time::timeout(Duration::from_secs(5), observer.entered.notified()).await?;
        fresh.add_pairing(&viewer);
        fresh.send_to_tracking_players(
            &CEntityStatus::new(
                entity.entity_id,
                pumpkin_data::entity::EntityStatus::Death as i8,
            ),
            &world,
        );
        entity.remove();
        observer.resume.notify_one();
        assert!(client.try_send_packet(&CKeepAlive::new(73)));

        assert_pairing_packets(peer, entity.entity_id).await?;
        server.shutdown().await;
        Ok(())
    }

    async fn assert_pairing_packets(
        peer: tokio::io::DuplexStream,
        entity_id: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let version = CURRENT_MC_VERSION;
        let spawn = CSpawnEntity::to_id(version);
        let equipment = CSetEquipment::to_id(version);
        let removal = CRemoveEntities::to_id(version);
        let status = CEntityStatus::to_id(version);
        let keep_alive = CKeepAlive::to_id(version);
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let packets = tokio::time::timeout(Duration::from_secs(5), async {
            let mut observed = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                let mut payload = packet.payload.as_ref();
                if packet.id == keep_alive {
                    let marker = payload.get_i64_be()?;
                    if marker == 71 {
                        continue;
                    }
                    if marker == 73 {
                        return Ok::<_, Box<dyn std::error::Error>>(observed);
                    }
                    assert_eq!(marker, 72);
                } else if packet.id == spawn {
                    assert_eq!(payload.get_var_int()?.0, entity_id);
                } else if packet.id == equipment {
                    let update = CSetEquipment::read(&mut payload, &version)?;
                    assert_eq!(update.entity_id.0, entity_id);
                    assert!(update.equipment.iter().any(|(id, stack)| {
                        *id == EquipmentSlot::MAIN_HAND.discriminant()
                            && stack.0.item.id == Item::IRON_SWORD.id
                    }));
                } else if packet.id == status {
                    assert_eq!(payload.get_i32_be()?, entity_id);
                } else if packet.id == removal {
                    assert_eq!(payload.get_var_int()?.0, 1);
                    assert_eq!(payload.get_var_int()?.0, entity_id);
                } else {
                    continue;
                }
                observed.push(packet.id);
            }
        })
        .await??;
        assert_eq!(
            packets,
            [
                keep_alive, spawn, keep_alive, spawn, equipment, removal, keep_alive, spawn,
                equipment, removal, spawn, equipment, removal, spawn, equipment, removal, spawn,
                equipment, keep_alive, spawn, equipment, status, removal
            ]
        );
        Ok(())
    }
}

#[cfg(test)]
mod vehicle_tests {
    use pumpkin_data::packet::clientbound::play::{ENTITY_POSITION_SYNC, MOVE_ENTITY_POS};

    use super::*;
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::vehicle_tests::{CENTER, TestResult, java_rider, vehicle_world};

    struct MovementObserver {
        absolute_updates: Arc<AtomicU32>,
        conflicting_position: Bytes,
        other_entity_position: Bytes,
    }

    impl EventRwHandler<PacketSentEvent> for MovementObserver {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == MOVE_ENTITY_POS.0 {
                    event.cancelled = true;
                } else if event.packet_id == ENTITY_POSITION_SYNC.0 {
                    if self.absolute_updates.fetch_add(1, Relaxed) == 0 {
                        event
                            .extra_packets
                            .push((event.packet_id, self.conflicting_position.clone()));
                    } else {
                        event.cancelled = true;
                        event
                            .extra_packets
                            .push((event.packet_id, event.payload.clone()));
                        event
                            .extra_packets
                            .push((event.packet_id, self.other_entity_position.clone()));
                    }
                }
            })
        }
    }

    async fn drain_motion(
        client: &JavaClient,
        decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
            tokio::io::DuplexStream,
        >,
    ) -> TestResult {
        use pumpkin_protocol::java::client::play::CKeepAlive;

        // A FIFO marker waits for writer-side packet callbacks, including cancelled frames.
        assert!(client.try_send_packet(&CKeepAlive::new(123)));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == pumpkin_data::packet::clientbound::play::KEEP_ALIVE.0 {
                    return Ok(());
                }
            }
        })
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_retries_tracking_until_the_viewers_last_position_is_correct() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (viewer, peer) = java_rider(&server, &world, "BoatWatcher")?;
        let mut decoder = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(peer);
        let client = viewer.client.java().ok_or("Missing Java client")?;
        client.set_player(viewer.clone());

        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let actor = boat.get_entity();
        viewer.watched_section.store(Cylindrical::new(
            actor.chunk_pos.load(),
            get_view_distance(&viewer),
        ));
        world
            .entity_tracker
            .add_entity(&(boat.clone() as Arc<dyn EntityBase>), &world);
        let tracker = world
            .entity_tracker
            .get_tracked_entity(actor.entity_id)
            .ok_or("Missing boat tracker")?;
        tracker.add_pairing(&viewer);
        let displaced = CENTER.add_raw(0.125, 0.0, 0.0);
        let position_body = |id| {
            let mut body = Vec::new();
            CEntityPositionSync::new(VarInt(id), CENTER, Vector3::default(), 0.0, 0.0, 0.0, false)
                .write_packet_data(&mut body, &CURRENT_MC_VERSION)?;
            Ok::<_, WritingError>(Bytes::from(body))
        };
        let absolute_updates = Arc::new(AtomicU32::new(0));
        server.plugin_manager.register_blocking(
            Arc::new(MovementObserver {
                absolute_updates: absolute_updates.clone(),
                conflicting_position: position_body(actor.entity_id)?,
                other_entity_position: position_body(actor.entity_id + 1)?,
            }),
            EventPriority::Normal,
            None,
        );

        assert!(!tracker.java_move_needs_repair.load(Relaxed));
        actor.set_pos(displaced);
        tracker.send_changes(&world);
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 0);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 1);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 1);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        tracker.send_changes(&world);
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 2);
        assert!(!tracker.java_move_needs_repair.load(Relaxed));

        absolute_updates.store(0, Relaxed);
        boat.teleport(CENTER.add_raw(1.0, 0.0, 0.0), None, None, world.clone());
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 1);
        tracker.send_changes(&world);
        drain_motion(client, &mut decoder).await?;
        assert_eq!(absolute_updates.load(Relaxed), 2);
        assert!(!tracker.java_move_needs_repair.load(Relaxed));

        client.clear_player();
        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod pairing_tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use pumpkin_protocol::{
        PacketDecodeError, RawPacket, ServerPacket,
        java::{
            client::play::{CKeepAlive, CSetPassengers},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };
    use tokio::io::{BufReader, DuplexStream};

    use super::*;
    use crate::entity::vehicle::{boat::BoatEntity, minecart::AbstractMinecart};
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::vehicle_tests::{CENTER, TestResult, java_rider, vehicle_world};
    use pumpkin_protocol::bedrock::{
        client::{mob_armor_equipment::CMobArmorEquipment, mob_equipment::CMobEquipment},
        network_item::NetworkItemStackDescriptor,
    };

    async fn tracking_frames(
        tracked: &TrackedEntity,
        world: &World,
        client: &JavaClient,
        decoder: &mut TCPNetworkDecoder<BufReader<DuplexStream>>,
    ) -> Result<Vec<RawPacket>, Box<dyn std::error::Error>> {
        tracked.send_changes(world);
        let movement_ids = [
            CEntityPositionSync::to_id(CURRENT_MC_VERSION),
            CEntityVelocity::to_id(CURRENT_MC_VERSION),
            CUpdateEntityPos::to_id(CURRENT_MC_VERSION),
            CUpdateEntityPosRot::to_id(CURRENT_MC_VERSION),
            CUpdateEntityRot::to_id(CURRENT_MC_VERSION),
        ];
        Ok(queued_packets(client, decoder)
            .await?
            .into_iter()
            .filter(|packet| movement_ids.contains(&packet.id))
            .collect())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tracked_head_rotation_drops_the_old_viewers_packet_batch() -> TestResult {
        use pumpkin_protocol::java::client::play::CSpawnEntity;

        const BROADCAST_YAW: u8 = 64;
        struct RepairViewer(Arc<TrackedEntity>, AtomicU32);

        impl EventRwHandler<PacketSentEvent> for RepairViewer {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async {
                    if event.packet_id == CHeadRot::to_id(CURRENT_MC_VERSION)
                        && CHeadRot::read(&mut event.payload.as_ref(), &CURRENT_MC_VERSION)
                            .is_ok_and(|packet| packet.head_yaw == BROADCAST_YAW)
                        && self.1.fetch_add(1, Relaxed) == 0
                    {
                        self.0.forget_player(&event.player);
                        self.0.add_pairing(&event.player);
                        event
                            .extra_packets
                            .push((event.packet_id, event.payload.clone()));
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Viewer")?;
        let client = viewer.client.java().ok_or("Java viewer")?;
        client.player.store(Arc::new(Some(viewer.clone())));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let actor =
            crate::entity::r#type::from_type(&EntityType::ZOMBIE, CENTER, &world, Uuid::new_v4());
        actor.get_entity().head_yaw.store(0.0);
        let tracked = Arc::new(TrackedEntity::new(actor, 8, 3, true));
        let viewer_id = viewer.gameprofile.id;
        let session = tracked
            .insert_viewer(&viewer)
            .ok_or("New viewer")?
            .session();
        assert!(tracked.is_seen_by(&viewer_id));
        let observer = Arc::new(RepairViewer(tracked.clone(), AtomicU32::new(0)));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

        let packet = CHeadRot::new(VarInt(tracked.entity_id), BROADCAST_YAW);
        tracked.send_to_tracking_players(&packet, &world);
        // The writer can enqueue a replacement pairing behind our first marker.
        let mut packets = queued_packets(client, &mut decoder).await?;
        packets.extend(queued_packets(client, &mut decoder).await?);
        assert_eq!(observer.1.load(Relaxed), 1);
        assert!(tracked.is_seen_by(&viewer_id));
        assert!(tracked.lock_pairing_session(session).is_none());
        assert!(
            packets
                .iter()
                .any(|packet| packet.id == CSpawnEntity::to_id(CURRENT_MC_VERSION))
        );
        let rotations = packets
            .iter()
            .filter(|packet| packet.id == CHeadRot::to_id(CURRENT_MC_VERSION))
            .map(|packet| CHeadRot::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rotations, [CHeadRot::new(VarInt(tracked.entity_id), 0)]);
        tracked.send_to_tracking_players(&packet, &world);
        assert_eq!(
            queued_packets(client, &mut decoder)
                .await?
                .iter()
                .filter(|packet| packet.id == CHeadRot::to_id(CURRENT_MC_VERSION))
                .count(),
            1
        );
        assert_eq!(observer.1.load(Relaxed), 2);
        client.player.store(Arc::new(None));
        client.close();
        server.shutdown().await;
        Ok(())
    }

    async fn queued_packets(
        client: &JavaClient,
        decoder: &mut TCPNetworkDecoder<BufReader<DuplexStream>>,
    ) -> Result<Vec<RawPacket>, Box<dyn std::error::Error>> {
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let packets = tokio::time::timeout(Duration::from_secs(5), async {
            let mut packets = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                    return Ok::<_, PacketDecodeError>(packets);
                }
                packets.push(packet);
            }
        })
        .await??;
        Ok(packets)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicate_registration_preserves_the_last_sent_position() -> TestResult {
        let folder = tempfile::tempdir()?;
        let (_, world) = vehicle_world(&folder).await?;
        let cart: Arc<dyn EntityBase> = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        world.add_entity_silent(cart.clone());
        let entity = cart.get_entity();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Missing tracker")?;
        assert_eq!(entity.last_sent_pos.load(), CENTER);

        let new_pos = CENTER.add_raw(0.5, 0.0, 0.0);
        entity.set_pos(new_pos);
        assert_eq!(entity.pos.load(), new_pos);
        world.entity_tracker.add_entity(&cart, &world);

        let current = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Missing tracker")?;
        assert!(Arc::ptr_eq(&tracked, &current));
        assert_eq!(entity.last_sent_pos.load(), CENTER);
        world.level.shutdown().await;
        Ok(())
    }

    fn bedrock_pig_spawn_width_after_unique_id(
        mut payload: &[u8],
    ) -> Result<Option<u32>, Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key;

        VarULong::read(&mut payload)?;
        String::read(&mut payload)?;
        Vector3::<f32>::read(&mut payload)?;
        Vector3::<f32>::read(&mut payload)?;
        Vector2::<f32>::read(&mut payload)?;
        f32::read(&mut payload)?;
        f32::read(&mut payload)?;
        assert_eq!(VarUInt::read(&mut payload)?.0, 0, "spawn attributes");
        let mut width = None;
        for _ in 0..VarUInt::read(&mut payload)?.0 {
            let key = VarUInt::read(&mut payload)?.0;
            let kind = VarUInt::read(&mut payload)?.0;
            assert_eq!(u32::from(u8::read(&mut payload)?), kind);
            match kind {
                0 => {
                    u8::read(&mut payload)?;
                }
                2 => {
                    VarInt::read(&mut payload)?;
                }
                3 => {
                    let value = f32::read(&mut payload)?;
                    if key == entity_data_key::WIDTH {
                        width = Some(value.to_bits());
                    }
                }
                7 => {
                    VarLong::read(&mut payload)?;
                }
                _ => {
                    return Err(format!("Unexpected pig metadata kind {kind} for key {key}").into());
                }
            }
        }
        Ok(width)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_dimensions_do_not_cross_a_replacement_spawn() -> TestResult {
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_protocol::bedrock::client::{CAddActor, CRemoveActor, CSetActorData};

        struct ReplaceViewer(Arc<TrackedEntity>, AtomicBool);
        impl EventRwHandler<PacketSentEvent> for ReplaceViewer {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CSetActorData::PACKET_ID
                        && VarULong::read(&mut event.payload.as_ref())
                            .is_ok_and(|actor| actor.0 == self.0.entity_id as u64)
                        && !self.1.swap(true, Relaxed)
                    {
                        self.0.remove_player(&event.player);
                        self.0.add_pairing(&event.player);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_player(&server, &world, "Viewer").await?;
        let pig = crate::entity::passive::pig::PigEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::PIG,
        ));
        assert!(world.spawn_entity(pig.clone()));
        let entity = pig.get_entity();
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Pig tracker")?;
        tracked.add_pairing(&viewer);
        let before = tracked
            .viewer_session(&viewer)
            .ok_or("Initial viewer session")?;
        while packets.try_recv().is_ok() {}
        let observer = Arc::new(ReplaceViewer(tracked.clone(), AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        let mut resized = entity.entity_dimension.load();
        resized.width -= 0.1;
        entity.set_default_dimensions(resized);
        assert!(observer.1.load(Relaxed));
        let after = tracked
            .viewer_session(&viewer)
            .ok_or("Replacement viewer session")?;
        assert_ne!(before.generation, after.generation);
        assert_eq!(
            entity.entity_dimension.load().width.to_bits(),
            resized.width.to_bits()
        );

        let mut actor_updates = Vec::new();
        let mut replacement_width = None;
        while let Ok(packet) = packets.try_recv() {
            let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
                continue;
            };
            let mut payload = payload.as_ref();
            let id = i32::from(id);
            let applies = match id {
                CAddActor::PACKET_ID | CRemoveActor::PACKET_ID => {
                    VarLong::read(&mut payload)?.0 == i64::from(entity.entity_id)
                }
                CSetActorData::PACKET_ID => {
                    VarULong::read(&mut payload)?.0 == entity.entity_id as u64
                }
                _ => false,
            };
            if !applies {
                continue;
            }
            actor_updates.push(id);
            if id == CAddActor::PACKET_ID {
                replacement_width = bedrock_pig_spawn_width_after_unique_id(payload)?;
            }
        }
        assert_eq!(
            actor_updates,
            [CRemoveActor::PACKET_ID, CAddActor::PACKET_ID]
        );
        assert_eq!(replacement_width, Some(resized.width.to_bits()));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_broadcast_drops_motion_from_before_a_viewer_repair() -> TestResult {
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_protocol::bedrock::client::CAddActor;

        struct RepairBedrockViewer {
            tracked: Arc<TrackedEntity>,
            viewer: Arc<Player>,
            repaired: AtomicBool,
        }

        impl EventRwHandler<PacketSentEvent> for RepairBedrockViewer {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let mut payload = event.payload.as_ref();
                    if event.packet_id != CSetActorMotion::PACKET_ID
                        || !VarULong::read(&mut payload)
                            .is_ok_and(|id| id.0 == self.tracked.entity_id as u64)
                    {
                        return;
                    }
                    if !self.repaired.swap(true, Relaxed) {
                        self.tracked
                            .entity
                            .get_entity()
                            .velocity
                            .store(Vector3::default());
                        self.tracked.forget_player(&self.viewer);
                        self.tracked.add_pairing(&self.viewer);
                    }
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (bedrock, mut packets) = bedrock_player(&server, &world, "BedrockViewer").await?;
        let actor =
            crate::entity::r#type::from_type(&EntityType::ZOMBIE, CENTER, &world, Uuid::new_v4());
        let velocity = Vector3::new(0.5, 0.0, 0.0);
        actor.get_entity().velocity.store(velocity);
        let tracked = Arc::new(TrackedEntity::new(actor, 8, 3, true));
        tracked
            .insert_viewer(&bedrock)
            .ok_or("New Bedrock viewer")?;
        let observer = Arc::new(RepairBedrockViewer {
            tracked: tracked.clone(),
            viewer: bedrock,
            repaired: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        while packets.try_recv().is_ok() {}

        let entity_id = tracked.entity_id;
        let bedrock_motion = CSetActorMotion {
            target_runtime_id: VarULong(entity_id as u64),
            motion: velocity.to_f32_lossy(),
            tick: VarULong(0),
        };
        tracked.send_to_tracking_players_bedrock(&bedrock_motion, &world);
        assert!(observer.repaired.load(Relaxed));
        assert_eq!(
            read_bedrock_motion_updates(&mut packets, entity_id)?,
            [(CAddActor::PACKET_ID, Vector3::default())],
            "old motion crossed the replacement spawn"
        );

        // A send for the current generation still delivers the primary and its observer extra.
        tracked.send_to_tracking_players_bedrock(&bedrock_motion, &world);
        assert_eq!(
            read_bedrock_motion_updates(&mut packets, entity_id)?,
            [(CSetActorMotion::PACKET_ID, bedrock_motion.motion); 2]
        );
        world.level.shutdown().await;
        Ok(())
    }

    type BedrockMotionUpdates = Vec<(i32, Vector3<f32>)>;

    fn read_bedrock_motion_updates(
        packets: &mut tokio::sync::mpsc::UnboundedReceiver<crate::net::bedrock::OutgoingPacket>,
        entity_id: i32,
    ) -> Result<BedrockMotionUpdates, Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::client::CAddActor;

        let mut updates = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
                continue;
            };
            let mut payload = payload.as_ref();
            let id = i32::from(id);
            match id {
                CAddActor::PACKET_ID if VarLong::read(&mut payload)?.0 == i64::from(entity_id) => {
                    let _runtime_id = VarULong::read(&mut payload)?;
                    let _entity_type = String::read(&mut payload)?;
                    let _position = Vector3::<f32>::read(&mut payload)?;
                    updates.push((id, Vector3::<f32>::read(&mut payload)?));
                }
                CSetActorMotion::PACKET_ID
                    if VarULong::read(&mut payload)?.0 == entity_id as u64 =>
                {
                    updates.push((id, Vector3::<f32>::read(&mut payload)?));
                }
                _ => {}
            }
        }
        Ok(updates)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pairing_retries_contended_effects_with_the_current_duration() -> TestResult {
        use crate::entity::passive::pig::PigEntity;
        use pumpkin_data::potion::Potion;
        use pumpkin_protocol::java::client::play::CUpdateMobEffect;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Viewer")?;
        let client = viewer.client.java().ok_or("Java viewer")?;
        client.player.store(Arc::new(Some(viewer.clone())));
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let living = pig.get_living_entity().ok_or("Living pig")?;
        let mut effect = Potion::FIRE_RESISTANCE
            .effects
            .first()
            .ok_or("Fire resistance")?
            .clone();
        effect.duration = 60;
        living.add_effect(effect);
        assert!(world.spawn_entity(pig.clone()));
        let tracker = world
            .entity_tracker
            .get_tracked_entity(pig.get_entity().entity_id)
            .ok_or("Pig tracker")?;

        let pairing = tracker.insert_viewer(&viewer).ok_or("New viewer")?;
        {
            let mut effects = living
                .active_effects
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            tracker.send_pairing_effects(&pairing, living);
            assert!(tracker.effect_retry_pending.load(Relaxed));
            for effect in effects.values_mut() {
                effect.duration -= 2;
            }
        }
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        assert!(
            queued_packets(client, &mut decoder)
                .await?
                .iter()
                .all(|packet| packet.id != CUpdateMobEffect::to_id(CURRENT_MC_VERSION))
        );
        world.entity_tracker.update_all(&world);
        let mut durations = Vec::new();
        for packet in queued_packets(client, &mut decoder).await? {
            if packet.id == CUpdateMobEffect::to_id(CURRENT_MC_VERSION) {
                let mut payload = packet.payload.as_ref();
                assert_eq!(payload.get_var_int()?.0, pig.get_entity().entity_id);
                let _effect = payload.get_var_int()?;
                let _amplifier = payload.get_var_int()?;
                durations.push(payload.get_var_int()?.0);
            }
        }
        assert_eq!(durations, [58]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retired_tracker_cannot_pair_a_snapshot_after_respawn() -> TestResult {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (rider, _rider_peer) = java_rider(&server, &world, "Notch")?;
        let (viewer, _viewer_peer) = java_rider(&server, &world, "jeb_")?;
        let rider_id = rider.get_entity().entity_id;
        let actor: Arc<dyn EntityBase> = rider;
        world.entity_tracker.add_entity(&actor, &world);
        let previous = world
            .entity_tracker
            .get_tracked_entity(rider_id)
            .ok_or("Previous tracker")?;
        world.entity_tracker.respawn_entity(&actor, &world);
        let current = world
            .entity_tracker
            .get_tracked_entity(rider_id)
            .ok_or("Current tracker")?;
        assert!(!Arc::ptr_eq(&previous, &current));
        previous.add_pairing(&viewer);
        assert!(!previous.is_seen_by(&viewer.gameprofile.id));
        current.add_pairing(&viewer);
        assert!(current.is_seen_by(&viewer.gameprofile.id));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_java_rider_sees_only_spawned_passengers_until_late_pairing() -> TestResult {
        use crate::world::vehicle_tests::mount_pig;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (rider, peer) = java_rider(&server, &world, "Rider")?;
        let client = rider.client.java().ok_or("Java rider")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let boat: Arc<dyn EntityBase> = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let pig = mount_pig(&world, &boat);
        let pig_id = pig.get_entity().entity_id;
        let carrier = boat.get_entity();
        let tracker = world
            .entity_tracker
            .get_tracked_entity(carrier.entity_id)
            .ok_or("Boat tracker")?;
        tracker.add_pairing(&rider);
        assert!(carrier.add_passenger(boat.clone(), rider.clone()));
        world
            .entity_tracker
            .get_tracked_entity(pig_id)
            .ok_or("Pig tracker")?
            .add_pairing(&rider);
        // Retirement must still detach the driver before the boat despawns.
        world.remove_entity(boat.as_ref());
        let mut lists = Vec::new();
        for packet in queued_packets(client, &mut decoder).await? {
            let mut payload = packet.payload.as_ref();
            if packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                && payload.get_var_int()?.0 == carrier.entity_id
            {
                let count = payload.get_var_int()?.0;
                lists.push(
                    (0..count)
                        .map(|_| payload.get_var_int().map(|id| id.0))
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
        }
        assert_eq!(
            lists,
            [
                vec![rider.entity_id()],
                vec![rider.entity_id(), pig_id],
                vec![]
            ]
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_cancelled_spawns_need_matching_replacements_before_passenger_links()
    -> TestResult {
        use crate::world::vehicle_tests::{bedrock_links, bedrock_rider};
        use pumpkin_protocol::bedrock::client::{CAddActor, CAddPlayer};

        struct ReplaceSpawn {
            actor_attempts: AtomicUsize,
            player_attempts: AtomicUsize,
            wrong_player: Bytes,
            renamed_player: Bytes,
        }

        impl EventRwHandler<PacketSentEvent> for ReplaceSpawn {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CAddActor::PACKET_ID {
                        event.cancelled = true;
                        if self.actor_attempts.fetch_add(1, Relaxed) != 0 {
                            event
                                .extra_packets
                                .push((event.packet_id, event.payload.clone()));
                        }
                    } else if event.packet_id == CAddPlayer::PACKET_ID {
                        event.cancelled = true;
                        let replacement = if self.player_attempts.fetch_add(1, Relaxed) == 0 {
                            &self.wrong_player
                        } else {
                            &self.renamed_player
                        };
                        event
                            .extra_packets
                            .push((event.packet_id, replacement.clone()));
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_rider(&server, &world, "Viewer").await?;
        let (rider, _peer) = java_rider(&server, &world, "Rider")?;
        let client = viewer.client.bedrock().ok_or("Bedrock viewer")?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let hull = boat.get_entity();
        world
            .entity_tracker
            .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
        hull.add_passenger_silently(boat.clone(), rider.clone());
        let carrier = world
            .entity_tracker
            .get_tracked_entity(hull.entity_id)
            .ok_or("Boat tracker")?;
        let passenger = world
            .entity_tracker
            .get_tracked_entity(rider.entity_id())
            .ok_or("Rider tracker")?;
        let (_, mut add_player) = rider.bedrock_spawn_packets();
        add_player.player_name = "Renamed".to_owned();
        let mut renamed_player = Vec::new();
        add_player.write_packet(&mut renamed_player)?;
        add_player.target_runtime_id = VarULong(u64::MAX);
        let mut wrong_player = Vec::new();
        add_player.write_packet(&mut wrong_player)?;
        let observer = Arc::new(ReplaceSpawn {
            actor_attempts: AtomicUsize::new(0),
            player_attempts: AtomicUsize::new(0),
            wrong_player: wrong_player.into(),
            renamed_player: renamed_player.into(),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

        carrier.add_pairing(&viewer);
        assert!(!carrier.is_seen_by(&viewer.gameprofile.id));
        carrier.add_pairing(&viewer);
        assert!(carrier.viewer_session(&viewer).is_some());
        // The player-list ADD and a replacement with the same UUID but a different
        // runtime ID cannot establish the passenger's visibility.
        passenger.add_pairing(&viewer);
        assert!(!passenger.is_seen_by(&viewer.gameprofile.id));
        assert!(bedrock_links(&mut packets, hull.entity_id)?.is_empty());
        passenger.add_pairing(&viewer);
        assert!(passenger.viewer_session(&viewer).is_some());
        assert_eq!(observer.actor_attempts.load(Relaxed), 2);
        assert_eq!(observer.player_attempts.load(Relaxed), 2);
        assert_eq!(
            bedrock_links(&mut packets, hull.entity_id)?,
            [(i64::from(rider.entity_id()), 1)]
        );
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_bedrock_rider_waits_for_hull_and_hidden_seat_pairing() -> TestResult {
        use crate::world::vehicle_tests::{bedrock_links, bedrock_rider};
        use pumpkin_protocol::bedrock::client::set_actor_data::{CSetActorData, entity_data_key};

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (front, _peer) = java_rider(&server, &world, "Front")?;
        let (rider, mut packets) = bedrock_rider(&server, &world, "Rear").await?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        let carrier = boat.get_entity();
        let tracker = world
            .entity_tracker
            .get_tracked_entity(carrier.entity_id)
            .ok_or("Boat tracker")?;
        world
            .entity_tracker
            .add_entity(&(front.clone() as Arc<dyn EntityBase>), &world);
        carrier.add_passenger_silently(boat.clone(), front.clone());
        tracker.add_pairing(&rider);
        assert!(carrier.add_passenger(boat.clone(), rider.clone()));
        let mut seats = Vec::new();
        let mut links = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
                continue;
            };
            let mut payload = data.as_ref();
            if i32::from(id) == CSetActorData::PACKET_ID {
                let actor = VarULong::read(&mut payload)?;
                if CSetActorData::updates_key(
                    &data,
                    actor,
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    entity_data_key::SEAT_OFFSET,
                )? {
                    seats.push(actor.0);
                }
            } else if i32::from(id) == CSetActorLink::PACKET_ID {
                assert_eq!(VarLong::read(&mut payload)?.0, i64::from(carrier.entity_id));
                links.push((VarLong::read(&mut payload)?.0, u8::read(&mut payload)?));
            }
        }
        assert_eq!(seats, [rider.entity_id() as u64]);
        let own_link = (i64::from(rider.entity_id()), 2);
        assert_eq!(links, [own_link]);

        tracker.forget_player(&rider);
        let pending = tracker.insert_viewer(&rider).ok_or("New viewer")?;
        carrier.remove_passenger(rider.entity_id());
        assert!(carrier.add_passenger_forced(boat.clone(), rider.clone()));
        assert!(bedrock_links(&mut packets, carrier.entity_id)?.is_empty());
        tracker.send_pairing(&pending);
        assert_eq!(bedrock_links(&mut packets, carrier.entity_id)?, [own_link]);
        world
            .entity_tracker
            .get_tracked_entity(front.entity_id())
            .ok_or("Front tracker")?
            .add_pairing(&rider);
        assert_eq!(
            bedrock_links(&mut packets, carrier.entity_id)?,
            [(i64::from(front.entity_id()), 1)]
        );
        world.remove_entity(boat.as_ref());
        assert_eq!(
            bedrock_links(&mut packets, carrier.entity_id)?,
            [(i64::from(rider.entity_id()), 0)]
        );
        let client = rider.client.bedrock().ok_or("Bedrock rider")?;
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_passenger_updates_wait_for_both_spawns_and_project_each_viewer() -> TestResult {
        use crate::entity::passive::pig::PigEntity;
        use crate::world::{
            boat_vehicle_tests::read_vehicle_passenger_updates,
            vehicle_tests::{bedrock_links, bedrock_rider},
        };

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (java, mut peer) = java_rider(&server, &world, "Java")?;
        let (bedrock, mut packets) = bedrock_rider(&server, &world, "Bedrock").await?;
        java.watched_section.store(bedrock.watched_section.load());
        let client = java.client.java().ok_or("Java viewer")?;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::OAK_BOAT,
        )));
        let front = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let back = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let carrier = boat.get_entity();
        let front_id = front.get_entity().entity_id;
        let back_id = back.get_entity().entity_id;
        assert!(world.spawn_entity(boat.clone()));
        assert!(world.spawn_entity(front.clone()));
        assert!(world.spawn_entity(back.clone()));
        let tracked = |id| {
            world
                .entity_tracker
                .get_tracked_entity(id)
                .ok_or("Missing tracker")
        };
        let boat_tracker = tracked(carrier.entity_id)?;
        let front_tracker = tracked(front_id)?;
        let back_tracker = tracked(back_id)?;
        for viewer in [&java, &bedrock] {
            front_tracker.add_pairing(viewer);
        }
        // Watching the chunk alone must not publish a link before the boat spawns.
        assert!(carrier.add_passenger(boat.clone(), front));
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        assert!(
            read_vehicle_passenger_updates(&mut peer, carrier.entity_id)
                .await?
                .0
                .is_empty()
        );
        assert!(bedrock_links(&mut packets, carrier.entity_id)?.is_empty());
        for viewer in [&java, &bedrock] {
            boat_tracker.add_pairing(viewer);
        }

        // Pause between viewer registration and the rider spawn on both editions.
        let pending_java = back_tracker.insert_viewer(&java).ok_or("New Java viewer")?;
        let pending_bedrock = back_tracker
            .insert_viewer(&bedrock)
            .ok_or("New Bedrock viewer")?;
        assert!(carrier.add_passenger(boat.clone(), back));
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (lists, _) = read_vehicle_passenger_updates(&mut peer, carrier.entity_id).await?;
        assert_eq!(lists, [vec![front_id], vec![front_id]]);
        assert_eq!(
            bedrock_links(&mut packets, carrier.entity_id)?,
            [(i64::from(front_id), 1)]
        );

        back_tracker.send_pairing(&pending_java);
        back_tracker.send_pairing(&pending_bedrock);
        front_tracker.forget_player(&bedrock);
        carrier.remove_passenger(front_id);
        carrier.remove_passenger(back_id);
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (lists, _) = read_vehicle_passenger_updates(&mut peer, carrier.entity_id).await?;
        assert_eq!(lists, [vec![front_id, back_id], vec![back_id], vec![]]);
        assert_eq!(
            bedrock_links(&mut packets, carrier.entity_id)?,
            [
                (i64::from(back_id), 2),
                (i64::from(back_id), 1),
                (i64::from(back_id), 0)
            ]
        );
        let client = bedrock.client.bedrock().ok_or("Bedrock viewer")?;
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn java_pairing_retries_a_contended_passenger_snapshot() -> TestResult {
        use crate::entity::vehicle::minecart::AbstractMinecart;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Viewer")?;
        let client = viewer.client.java().ok_or("Java viewer")?;
        client.player.store(Arc::new(Some(viewer.clone())));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let (rider, _rider_peer) = java_rider(&server, &world, "FirstRider")?;
        let rider_id = rider.entity_id();
        let (second, _second_peer) = java_rider(&server, &world, "SecondRider")?;
        let second_id = second.entity_id();
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let entity = cart.get_entity();
        assert!(world.spawn_entity(cart.clone()));
        let tracker = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Minecart tracker")?;
        world
            .entity_tracker
            .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
        world
            .entity_tracker
            .get_tracked_entity(rider.entity_id())
            .ok_or("Rider tracker")?
            .add_pairing(&viewer);
        world
            .entity_tracker
            .add_entity(&(second.clone() as Arc<dyn EntityBase>), &world);
        world
            .entity_tracker
            .get_tracked_entity(second_id)
            .ok_or("Second rider tracker")?
            .add_pairing(&viewer);
        entity.add_passenger_silently(cart.clone(), rider);
        let retry_pending = {
            let _passengers = entity
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tracker.add_pairing(&viewer);
            tracker.passenger_retry_pending.load(Relaxed)
        };
        assert!(retry_pending);

        // The deferred snapshot must include a rider attached while the first send was busy.
        entity.add_passenger_silently(cart.clone(), second);
        tracker.flush_pairing_passengers();
        assert!(!tracker.passenger_retry_pending.load(Relaxed));
        let packets = queued_packets(client, &mut decoder).await?;
        let mut passengers = packets
            .iter()
            .filter(|packet| packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION));
        let mut payload = passengers
            .next()
            .ok_or("Changed snapshot retry")?
            .payload
            .as_ref();
        assert_eq!(payload.get_var_int()?.0, tracker.entity_id);
        assert_eq!(payload.get_var_int()?.0, 2);
        assert_eq!(payload.get_var_int()?.0, rider_id);
        assert_eq!(payload.get_var_int()?.0, second_id);
        assert!(passengers.next().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn java_pairing_retries_a_contended_carrier_lookup() -> TestResult {
        use crate::entity::passive::pig::PigEntity;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Notch")?;
        let client = viewer.client.java().ok_or("Java viewer")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let rider = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let carrier = cart.get_entity();
        let pig = rider.get_entity();
        viewer.watched_section.store(Cylindrical::new(
            Vector2::new(32, 32),
            std::num::NonZeroU8::MIN,
        ));
        assert!(world.spawn_entity(cart.clone()));
        assert!(world.spawn_entity(rider.clone()));
        world
            .entity_tracker
            .get_tracked_entity(carrier.entity_id)
            .ok_or("Minecart tracker")?
            .add_pairing(&viewer);
        carrier.add_passenger_silently(cart.clone(), rider.clone());
        let tracked_pig = world
            .entity_tracker
            .get_tracked_entity(pig.entity_id)
            .ok_or("Pig tracker")?;
        let _ = queued_packets(client, &mut decoder).await?;

        let retry_pending = {
            let _vehicle = pig
                .vehicle
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            tracked_pig.add_pairing(&viewer);
            tracked_pig.passenger_retry_pending.load(Relaxed)
        };
        assert!(retry_pending);
        let passenger_packet = CSetPassengers::to_id(CURRENT_MC_VERSION);
        assert!(
            queued_packets(client, &mut decoder)
                .await?
                .iter()
                .all(|packet| packet.id != passenger_packet)
        );
        tracked_pig.flush_pairing_passengers();
        let packets = queued_packets(client, &mut decoder).await?;
        let packet = packets
            .iter()
            .find(|packet| packet.id == passenger_packet)
            .ok_or("No passenger link after releasing the carrier lock")?;
        let mut payload = packet.payload.as_ref();
        assert_eq!(payload.get_var_int()?.0, carrier.entity_id);
        assert_eq!(payload.get_var_int()?.0, 1);
        assert_eq!(payload.get_var_int()?.0, pig.entity_id);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_pairing_clears_a_hand_changed_during_the_next_packet() -> TestResult {
        use crate::entity::mob::Mob;
        use crate::entity::passive::pig::PigEntity;
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_data::item::Item;
        use pumpkin_protocol::bedrock::server::inventory_transaction::WINDOW_ID_OFF_HAND;

        struct ClearMainHand(Arc<PigEntity>, AtomicBool);
        impl EventRwHandler<PacketSentEvent> for ClearMainHand {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let mut payload = event.payload.as_ref();
                    if event.packet_id == CMobEquipment::PACKET_ID
                        && VarULong::read(&mut payload)
                            .is_ok_and(|id| id.0 == self.0.get_entity().entity_id as u64)
                        && NetworkItemStackDescriptor::read(&mut payload).is_ok()
                        && u8::read(&mut payload).is_ok()
                        && u8::read(&mut payload).is_ok()
                        && u8::read(&mut payload).is_ok_and(|id| id == WINDOW_ID_OFF_HAND as u8)
                        && !self.1.swap(true, Relaxed)
                    {
                        self.0
                            .get_mob_entity()
                            .living_entity
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .equipment
                            .remove(&EquipmentSlot::MAIN_HAND);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_player(&server, &world, "Viewer").await?;
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let mob = pig.get_mob_entity();
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::SHIELD));
        mob.set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::STICK));
        assert!(world.spawn_entity(pig.clone()));
        let id = pig.get_entity().entity_id;
        let tracker = world
            .entity_tracker
            .get_tracked_entity(id)
            .ok_or("Pig tracker")?;
        let observer = Arc::new(ClearMainHand(pig, AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        while packets.try_recv().is_ok() {}
        tracker.add_pairing(&viewer);
        assert!(observer.1.load(Relaxed));
        let mut main_hand = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            if let Some((packet_id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(packet_id) == CMobEquipment::PACKET_ID
            {
                let mut payload = payload.as_ref();
                if VarULong::read(&mut payload)?.0 != id as u64 {
                    continue;
                }
                let item = NetworkItemStackDescriptor::read(&mut payload)?;
                let _slot = u8::read(&mut payload)?;
                let _selected = u8::read(&mut payload)?;
                if u8::read(&mut payload)? == 0 {
                    main_hand.push(item.id == 0);
                }
            }
        }
        assert_eq!(main_hand, [false, true]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_pairing_resends_the_surviving_rider_in_the_front_seat() -> TestResult {
        use crate::entity::vehicle::minecart::AbstractMinecart;
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_protocol::bedrock::client::CSetActorLink;

        struct DismountFront(Arc<AbstractMinecart>, i32, AtomicBool);
        impl EventRwHandler<PacketSentEvent> for DismountFront {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let mut payload = event.payload.as_ref();
                    if event.packet_id == CSetActorLink::PACKET_ID
                        && VarLong::read(&mut payload)
                            .is_ok_and(|id| id.0 == i64::from(self.0.get_entity().entity_id))
                        && VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(self.1))
                        && u8::read(&mut payload).is_ok_and(|kind| kind == 1)
                        && !self.2.swap(true, Relaxed)
                    {
                        self.0.get_entity().remove_passenger_sync(self.1);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_player(&server, &world, "Viewer").await?;
        viewer.watched_section.store(Cylindrical::new(
            Vector2::new(32, 32),
            std::num::NonZeroU8::MIN,
        ));
        let (front, _front_peer) = java_rider(&server, &world, "FrontRider")?;
        let (back, _back_peer) = java_rider(&server, &world, "RearRider")?;
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let entity = cart.get_entity();
        assert!(world.spawn_entity(cart.clone()));
        let tracker = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Minecart tracker")?;
        let front_id = front.entity_id();
        let back_id = back.entity_id();
        for rider in [&front, &back] {
            world
                .entity_tracker
                .add_entity(&(rider.clone() as Arc<dyn EntityBase>), &world);
            world
                .entity_tracker
                .get_tracked_entity(rider.entity_id())
                .ok_or("Rider tracker")?
                .add_pairing(&viewer);
        }
        entity.add_passenger_silently(cart.clone(), front);
        entity.add_passenger_silently(cart.clone(), back);
        let observer = Arc::new(DismountFront(
            cart.clone(),
            front_id,
            AtomicBool::new(false),
        ));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        while packets.try_recv().is_ok() {}

        let passengers = entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tracker.add_pairing(&viewer);
        assert!(!observer.2.load(Relaxed));
        drop(passengers);
        tracker.flush_pairing_passengers();
        assert!(observer.2.load(Relaxed));
        assert!(!entity.has_passenger(front_id));
        let mut links = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CSetActorLink::PACKET_ID
            {
                let mut payload = payload.as_ref();
                let carrier = VarLong::read(&mut payload)?.0;
                let rider = VarLong::read(&mut payload)?.0;
                let kind = u8::read(&mut payload)?;
                if carrier == i64::from(entity.entity_id) && kind != 0 {
                    links.push((rider, kind));
                }
            }
        }
        assert_eq!(links, [(i64::from(back_id), 1)]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_player_pairing_drops_embedded_links_before_player_list_observation()
    -> TestResult {
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_protocol::bedrock::client::{CAddPlayer, CPlayerList};

        struct DismountOnList(Arc<Player>, i32, AtomicBool);
        impl EventRwHandler<PacketSentEvent> for DismountOnList {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CPlayerList::PACKET_ID && !self.2.swap(true, Relaxed) {
                        self.0.get_entity().remove_passenger_sync(self.1);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_player(&server, &world, "Viewer").await?;
        let (carrier, _peer) = java_rider(&server, &world, "Carrier")?;
        let (rider, _rider_peer) = java_rider(&server, &world, "Rider")?;
        let client = viewer.client.bedrock().ok_or("Bedrock viewer")?;
        let actor: Arc<dyn EntityBase> = carrier.clone();
        world.entity_tracker.add_entity(&actor, &world);
        let entity = carrier.get_entity();
        let tracker = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Carrier tracker")?;
        let rider_id = rider.entity_id();
        // A plugin can supply a player root even though normal admission rejects it.
        assert!(!entity.add_passenger_forced(actor.clone(), rider.clone()));
        entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(rider.clone());
        rider.get_entity().set_vehicle(Some(Arc::downgrade(&actor)));
        let (_, mut add_player) = carrier.bedrock_spawn_packets();
        assert_eq!(add_player.actor_links.len(), 1);
        let linked_size = client.serialize_packet(&add_player)?.len();
        add_player.actor_links.clear();
        let unlinked_size = client.serialize_packet(&add_player)?.len();
        assert!(unlinked_size < linked_size);
        // Initial registration may already have paired the nearby viewer.
        tracker.forget_player(&viewer);
        while packets.try_recv().is_ok() {}
        let observer = Arc::new(DismountOnList(
            carrier.clone(),
            rider_id,
            AtomicBool::new(false),
        ));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

        tracker.add_pairing(&viewer);
        assert!(observer.2.load(Relaxed));
        assert!(!entity.has_passenger(rider_id));
        let mut spawns = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            if crate::net::bedrock::split_raw_packet(&packet.data)
                .is_some_and(|(id, _)| i32::from(id) == CAddPlayer::PACKET_ID)
            {
                spawns.push(packet.data.len());
            }
        }
        // Metadata fields can be serialized in different orders. The embedded
        // link is the only field removed between the two reference packets.
        assert_eq!(spawns, [unlinked_size]);
        client.clear_player();
        client.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tracker_tick_delivers_the_pairing_equipment_retry() -> TestResult {
        use crate::entity::{mob::Mob, passive::pig::PigEntity};
        use pumpkin_data::item::Item;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Viewer")?;
        let client = viewer.client.java().ok_or("Missing Java viewer")?;
        client.player.store(Arc::new(Some(viewer.clone())));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let mob = pig.get_mob_entity();
        let id = pig.get_entity().entity_id;
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::STICK));
        world.spawn_entity(pig.clone());
        let tracked = world
            .entity_tracker
            .get_tracked_entity(id)
            .ok_or("Pig tracker")?;
        let session = tracked
            .insert_viewer(&viewer)
            .ok_or("New viewer")?
            .session();
        let equipment = mob
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tracked.send_pairing_equipment(&mob.living_entity, &viewer, session);
        tracked.flush_pairing_equipment();
        drop(equipment);
        assert!(tracked.equipment_retry_pending.load(Relaxed));
        assert!(
            queued_packets(client, &mut decoder)
                .await?
                .iter()
                .all(|packet| packet.id != CSetEquipment::to_id(CURRENT_MC_VERSION))
        );

        // Change the snapshot without queueing the ordinary equipment broadcast.
        mob.living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::CARROT));
        world.entity_tracker.update_all(&world);
        let packets = queued_packets(client, &mut decoder).await?;
        let mut equipment = packets
            .iter()
            .filter(|packet| packet.id == CSetEquipment::to_id(CURRENT_MC_VERSION));
        let update = equipment.next().ok_or("Viewer equipment packet")?;
        let packet = CSetEquipment::read(&mut update.payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_eq!(packet.entity_id.0, id);
        let main_hand: Vec<_> = packet
            .equipment
            .iter()
            .filter_map(|(slot, stack)| {
                (*slot == EquipmentSlot::MAIN_HAND.discriminant())
                    .then_some((stack.0.item, stack.0.item_count))
            })
            .collect();
        assert_eq!(main_hand, [(&Item::CARROT, 1)]);
        assert!(equipment.next().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    struct WithholdRepairOnce {
        viewer: Uuid,
        packet_id: i32,
        replacement: Option<Bytes>,
        ran: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for WithholdRepairOnce {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == self.packet_id
                    && event.player.gameprofile.id == self.viewer
                    && !self.ran.swap(true, Relaxed)
                {
                    event.cancelled = true;
                    if let Some(replacement) = &self.replacement {
                        event
                            .extra_packets
                            .push((self.packet_id, replacement.clone()));
                    }
                }
            })
        }
    }

    struct RelocateOnSecondMovement {
        actor: Arc<dyn EntityBase>,
        destination: Vector3<f64>,
        packet_id: i32,
        deliveries: AtomicUsize,
        extras: Vec<(i32, Bytes)>,
    }

    impl EventRwHandler<PacketSentEvent> for RelocateOnSecondMovement {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let entity = self.actor.get_entity();
                let mut payload = event.payload.as_ref();
                if event.packet_id == self.packet_id
                    && VarULong::read(&mut payload).is_ok_and(|id| id.0 == entity.entity_id as u64)
                    && self.deliveries.fetch_add(1, Relaxed) == 1
                {
                    entity.set_pos(self.destination);
                    event.extra_packets.extend(self.extras.iter().cloned());
                }
            })
        }
    }

    fn bedrock_motion_extras(
        client: &crate::net::bedrock::BedrockClient,
        actors: [u64; 2],
    ) -> Result<Vec<(i32, Bytes)>, Box<dyn std::error::Error>> {
        let mut extras = Vec::new();
        for actor in actors {
            let frame = client.serialize_packet(&CSetActorMotion {
                target_runtime_id: VarULong(actor),
                motion: Vector3::new(1.0, 0.0, 0.0),
                tick: VarULong(0),
            })?;
            let (_, payload) = crate::net::bedrock::split_raw_packet(&frame)
                .ok_or("Velocity replacement frame")?;
            extras.push((CSetActorMotion::PACKET_ID, payload));
        }
        Ok(extras)
    }

    fn assert_bedrock_movement_extras(
        queues: [&mut crate::world::vehicle_tests::BedrockQueue; 2],
        cart_actor: u64,
        unrelated_actor: u64,
    ) -> TestResult {
        let mut deltas = 0;
        let mut velocity_actors = Vec::new();
        for queue in queues {
            while let Ok(packet) = queue.try_recv() {
                if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) {
                    if i32::from(id) == CMoveActorDelta::PACKET_ID {
                        assert_eq!(VarULong::read(&mut payload.as_ref())?.0, cart_actor);
                        deltas += 1;
                    } else if i32::from(id) == CSetActorMotion::PACKET_ID {
                        velocity_actors.push(VarULong::read(&mut payload.as_ref())?.0);
                    }
                }
            }
        }
        assert_eq!(deltas, 1);
        assert_eq!(velocity_actors, [unrelated_actor]);
        Ok(())
    }

    fn bedrock_position_deltas(
        queue: &mut crate::world::vehicle_tests::BedrockQueue,
        entity_id: i32,
    ) -> Vec<Bytes> {
        let mut updates = Vec::new();
        while let Ok(packet) = queue.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CMoveActorDelta::PACKET_ID
                && VarULong::read(&mut payload.as_ref()).is_ok_and(|id| id.0 == entity_id as u64)
            {
                updates.push(payload);
            }
        }
        updates
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_motion_delivery_uses_the_last_overlapping_frame() -> TestResult {
        use crate::world::vehicle_tests::bedrock_rider;
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, _packets) = bedrock_rider(&server, &world, "Notch").await?;
        let client = viewer.client.bedrock().ok_or("Bedrock viewer")?;
        let actor = viewer.entity_id() as u64;
        let extras = bedrock_motion_extras(client, [actor, actor + 1])?;
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(
                Arc::new(RelocateOnSecondMovement {
                    actor: viewer.clone(),
                    destination: viewer.get_entity().pos.load(),
                    packet_id: CSetActorMotion::PACKET_ID,
                    extras,
                    deliveries: AtomicUsize::new(1),
                }),
                EventPriority::Normal,
                None,
            );
        // The second send is followed by a position change and another
        // actor's velocity. Neither replaces this actor's velocity.
        let position = client.serialize_packet(&CMoveActorDelta::new(
            VarULong(actor),
            MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
            0.0,
            0.0,
            0.0,
            1,
            0,
            0,
        ))?;
        let (_, payload) =
            crate::net::bedrock::split_raw_packet(&position).ok_or("Position frame")?;
        let mut unrelated = bedrock_motion_extras(client, [actor + 1, actor + 2])?;
        unrelated.push((CMoveActorDelta::PACKET_ID, payload));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(
                Arc::new(RelocateOnSecondMovement {
                    actor: viewer.clone(),
                    destination: viewer.get_entity().pos.load(),
                    packet_id: CSetActorMotion::PACKET_ID,
                    extras: unrelated,
                    deliveries: AtomicUsize::new(0),
                }),
                EventPriority::Normal,
                None,
            );
        let frame = client.serialize_packet(&CSetActorMotion {
            target_runtime_id: VarULong(actor),
            motion: Vector3::new(0.0, 1.0, 0.0),
            tick: VarULong(0),
        })?;
        assert!(!client.try_enqueue_actor_movement(frame.clone(), actor, || Some(())));
        assert!(client.try_enqueue_actor_movement(frame, actor, || Some(())));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn partial_bedrock_vehicle_movement_repairs_an_unchanged_baseline() -> TestResult {
        use crate::world::vehicle_tests::bedrock_rider;

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (first, mut first_packets) = bedrock_rider(&server, &world, "Notch").await?;
        let (second, mut second_packets) = bedrock_rider(&server, &world, "jeb_").await?;
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let entity = cart.get_entity();
        world.add_entity_silent(cart.clone());
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Minecart tracker")?;
        assert!(tracked.insert_viewer(&first).is_some());
        assert!(tracked.insert_viewer(&second).is_some());
        let destination = cart.bedrock_pos();
        let client = first.client.bedrock().ok_or("Bedrock viewer")?;
        let extras =
            bedrock_motion_extras(client, [entity.entity_id as u64, first.entity_id() as u64])?;
        let listener = Arc::new(RelocateOnSecondMovement {
            actor: cart.clone(),
            destination: CENTER,
            packet_id: CMoveActorDelta::PACKET_ID,
            extras,
            deliveries: AtomicUsize::new(0),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
        entity.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
        tracked.send_changes(&world);
        assert_eq!(entity.pos.load(), CENTER);
        assert_eq!(listener.deliveries.load(Relaxed), 2);
        assert_bedrock_movement_extras(
            [&mut first_packets, &mut second_packets],
            entity.entity_id as u64,
            first.entity_id() as u64,
        )?;
        let rotation_only = client.serialize_packet(&CMoveActorDelta::new(
            VarULong(entity.entity_id as u64),
            MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
            0.0,
            0.0,
            0.0,
            0,
            0,
            0,
        ))?;
        let (_, payload) = crate::net::bedrock::split_raw_packet(&rotation_only)
            .ok_or("Rotation-only replacement frame")?;
        let veto = Arc::new(WithholdRepairOnce {
            viewer: first.gameprofile.id,
            packet_id: CMoveActorDelta::PACKET_ID,
            replacement: Some(payload.clone()),
            ran: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(veto.clone(), EventPriority::Normal, None);
        tracked.send_changes(&world);
        assert!(veto.ran.load(Relaxed));
        assert_eq!(
            bedrock_position_deltas(&mut first_packets, entity.entity_id),
            [payload]
        );
        assert_eq!(
            bedrock_position_deltas(&mut second_packets, entity.entity_id).len(),
            1
        );
        tracked.send_changes(&world);
        for queue in [&mut first_packets, &mut second_packets] {
            let repairs = bedrock_position_deltas(queue, entity.entity_id);
            let [repair] = repairs.as_slice() else {
                return Err("Expected one full Bedrock repair per watcher".into());
            };
            let mut payload = repair.as_ref();
            assert_eq!(VarULong::read(&mut payload)?.0, entity.entity_id as u64);
            for coordinate in [destination.x, destination.y, destination.z] {
                assert!(bool::read(&mut payload)?);
                assert_eq!(f32::read(&mut payload)?, coordinate as f32);
            }
        }
        tracked.send_changes(&world);
        assert!(bedrock_position_deltas(&mut first_packets, entity.entity_id).is_empty());
        assert!(bedrock_position_deltas(&mut second_packets, entity.entity_id).is_empty());
        for player in [&first, &second] {
            let client = player.client.bedrock().ok_or("Bedrock viewer")?;
            client.clear_player();
            client.close().await;
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn partial_bedrock_vehicle_velocity_repairs_the_stop_packet() -> TestResult {
        use crate::world::vehicle_tests::{BedrockQueue, bedrock_rider};

        struct StopOnSecondViewer(Arc<AbstractMinecart>, AtomicUsize);

        impl EventRwHandler<PacketSentEvent> for StopOnSecondViewer {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let entity = self.0.get_entity();
                    if event.packet_id == CSetActorMotion::PACKET_ID
                        && VarULong::read(&mut event.payload.as_ref())
                            .is_ok_and(|actor| actor.0 == entity.entity_id as u64)
                        && self.1.fetch_add(1, Relaxed) == 1
                    {
                        entity.velocity.store(Vector3::default());
                        entity.set_pos(CENTER.add_raw(1.0, 0.0, 0.0));
                    }
                })
            }
        }

        fn velocities(queue: &mut BedrockQueue, entity_id: i32) -> Vec<f32> {
            let mut velocities = Vec::new();
            while let Ok(packet) = queue.try_recv() {
                if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                    && i32::from(id) == CSetActorMotion::PACKET_ID
                {
                    let mut data = payload.as_ref();
                    if VarULong::read(&mut data).is_ok_and(|actor| actor.0 == entity_id as u64)
                        && let Ok(x) = f32::read(&mut data)
                    {
                        velocities.push(x);
                    }
                }
            }
            velocities
        }

        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (first, mut first_packets) = bedrock_rider(&server, &world, "Notch").await?;
        let (second, mut second_packets) = bedrock_rider(&server, &world, "jeb_").await?;
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let entity = cart.get_entity();
        world.add_entity_silent(cart.clone());
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Minecart tracker")?;
        assert!(tracked.insert_viewer(&first).is_some());
        assert!(tracked.insert_viewer(&second).is_some());
        let listener = Arc::new(StopOnSecondViewer(cart.clone(), AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
        entity.velocity.store(Vector3::new(1.0, 0.0, 0.0));
        entity.velocity_dirty.store(true, Relaxed);
        tracked.send_changes(&world);
        let mut delivered = velocities(&mut first_packets, entity.entity_id);
        delivered.extend(velocities(&mut second_packets, entity.entity_id));
        assert_eq!(delivered, [1.0]);
        assert_eq!(entity.velocity.load(), Vector3::default());
        assert_eq!(listener.1.load(Relaxed), 2);
        tracked.send_changes(&world);
        for queue in [&mut first_packets, &mut second_packets] {
            assert_eq!(velocities(queue, entity.entity_id), [0.0]);
        }

        for player in [&first, &second] {
            let client = player.client.bedrock().ok_or("Bedrock viewer")?;
            client.clear_player();
            client.close().await;
        }
        world.level.shutdown().await;
        Ok(())
    }

    struct ObservePassengerExtra {
        carrier_id: i32,
        payload: Bytes,
        called: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for ObservePassengerExtra {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                    && event
                        .payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == self.carrier_id)
                    && !self.called.swap(true, Relaxed)
                {
                    event
                        .extra_packets
                        .push((event.packet_id, self.payload.clone()));
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn current_passenger_update_keeps_plugin_extra() -> TestResult {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Notch")?;
        let client = viewer.client.java().ok_or("Java viewer")?;
        client.player.store(Arc::new(Some(viewer.clone())));
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let cart = Arc::new(AbstractMinecart::from_entity(Entity::new(
            world.clone(),
            CENTER,
            &EntityType::MINECART,
        )));
        let carrier_id = cart.get_entity().entity_id;
        assert!(world.spawn_entity(cart));
        let tracked = world
            .entity_tracker
            .get_tracked_entity(carrier_id)
            .ok_or("Cart tracker")?;
        tracked.add_pairing(&viewer);
        let fake = VarInt(999_999);
        let mut payload = Vec::new();
        CSetPassengers::new(VarInt(carrier_id), &[fake])
            .write_packet_data(&mut payload, &CURRENT_MC_VERSION)?;
        let observer = Arc::new(ObservePassengerExtra {
            carrier_id,
            payload: payload.into(),
            called: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        tracked.broadcast_passenger_update(Some(&viewer), &[], &[], false);
        let mut lists = Vec::new();
        for packet in queued_packets(client, &mut decoder).await? {
            let mut data = packet.payload.as_ref();
            if packet.id == CSetPassengers::to_id(CURRENT_MC_VERSION)
                && data.get_var_int()?.0 == carrier_id
            {
                let count = data.get_var_int()?.0;
                let ids = (0..count)
                    .map(|_| data.get_var_int())
                    .collect::<Result<Vec<_>, _>>()?;
                lists.push(ids);
            }
        }
        assert!(observer.called.load(Relaxed));
        assert_eq!(lists, [vec![], vec![fake]]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_position_sync_sends_impact_and_advances_tracking_interval() -> TestResult {
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, peer) = java_rider(&server, &world, "Notch")?;
        let client = viewer.client.java().ok_or("Missing Java viewer")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let boat_type = &EntityType::OAK_BOAT;
        let boat = Arc::new(BoatEntity::new(Entity::new(
            world.clone(),
            CENTER.add_raw(0.0, 0.125, 0.0),
            boat_type,
        )));
        let entity = boat.get_entity();
        let tracked = TrackedEntity::new(
            boat.clone(),
            boat_type.client_tracking_range,
            boat_type.update_interval,
            boat_type.track_deltas,
        );
        assert!(tracked.insert_viewer(&viewer).is_some());
        assert_eq!(tracked.update_interval, 3);
        assert!(
            !tracking_frames(&tracked, &world, client, &mut decoder)
                .await?
                .is_empty()
        );
        assert_eq!(tracked.tick_count.load(Relaxed), 1);
        assert!(!entity.synched_data.is_dirty());
        assert!(!entity.velocity_dirty.load(Relaxed));

        // Impact at a non-due tick, with the movement and rebound supplied by physics.
        let rebound = Vector3::new(0.0, 0.208_666_669_776, 0.0);
        entity.set_pos(CENTER);
        entity.velocity.store(rebound);
        entity.on_ground.store(true, Relaxed);
        entity.sync_position.store(true, Relaxed);
        let impact = tracking_frames(&tracked, &world, client, &mut decoder).await?;
        assert_eq!(
            impact.iter().map(|packet| packet.id).collect::<Vec<_>>(),
            [
                CEntityVelocity::to_id(CURRENT_MC_VERSION),
                CEntityPositionSync::to_id(CURRENT_MC_VERSION),
            ]
        );
        let mut expected = Vec::new();
        CEntityVelocity::new(entity.entity_id.into(), rebound)
            .write_packet_data(&mut expected, &CURRENT_MC_VERSION)?;
        assert_eq!(impact[0].payload.as_ref(), expected);
        expected.clear();
        CEntityPositionSync::new(
            entity.entity_id.into(),
            CENTER,
            rebound,
            0.0,
            0.0,
            0.0,
            true,
        )
        .write_packet_data(&mut expected, &CURRENT_MC_VERSION)?;
        assert_eq!(impact[1].payload.as_ref(), expected);
        assert_eq!(tracked.tick_count.load(Relaxed), 4);
        assert!(!entity.sync_position.load(Relaxed));

        entity.set_pos(CENTER + rebound);
        entity.on_ground.store(false, Relaxed);
        for _ in 0..2 {
            assert!(
                tracking_frames(&tracked, &world, client, &mut decoder)
                    .await?
                    .is_empty()
            );
        }
        let next = tracking_frames(&tracked, &world, client, &mut decoder).await?;
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].id, CEntityPositionSync::to_id(CURRENT_MC_VERSION));
        assert_eq!(tracked.tick_count.load(Relaxed), 7);

        // A sync on an already-due tick still moves to the next interval.
        tracked.tick_count.store(9, Relaxed);
        entity.sync_position.store(true, Relaxed);
        assert!(
            tracking_frames(&tracked, &world, client, &mut decoder)
                .await?
                .is_empty()
        );
        assert_eq!(tracked.tick_count.load(Relaxed), 13);
        world.level.shutdown().await;
        Ok(())
    }

    #[derive(Debug, PartialEq, Eq)]
    struct BedrockEquipmentEntries {
        armor: Vec<[i16; 5]>,
        offhand: Vec<i16>,
    }

    fn tracker_bedrock_equipment_entries(
        packets: &mut tokio::sync::mpsc::UnboundedReceiver<crate::net::bedrock::OutgoingPacket>,
        entity_id: i32,
    ) -> Result<BedrockEquipmentEntries, Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::server::inventory_transaction::WINDOW_ID_OFF_HAND;

        let mut armor = Vec::new();
        let mut offhand = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
                continue;
            };
            let id = i32::from(id);
            if id != CMobEquipment::PACKET_ID && id != CMobArmorEquipment::PACKET_ID {
                continue;
            }
            let mut payload = payload.as_ref();
            if VarULong::read(&mut payload)?.0 != entity_id as u64 {
                continue;
            }
            if id == CMobEquipment::PACKET_ID {
                let item = NetworkItemStackDescriptor::read(&mut payload)?;
                let _slot = u8::read(&mut payload)?;
                let _selected = u8::read(&mut payload)?;
                assert_eq!(u8::read(&mut payload)?, WINDOW_ID_OFF_HAND as u8);
                offhand.push(item.id);
            } else {
                let mut slots = [0; 5];
                for slot in &mut slots {
                    *slot = NetworkItemStackDescriptor::read(&mut payload)?.id;
                }
                armor.push(slots);
            }
            assert!(payload.is_empty());
        }
        Ok(BedrockEquipmentEntries { armor, offhand })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_full_equipment_retry_clears_previously_delivered_groups() -> TestResult {
        use crate::entity::{mob::Mob, passive::pig::PigEntity};
        use crate::world::item_inventory_tests::bedrock_player;
        use pumpkin_data::item::Item;
        let folder = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&folder).await?;
        let (viewer, mut packets) = bedrock_player(&server, &world, "BedrockViewer").await?;
        let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
        let tracked = TrackedEntity::new(pig.clone(), 8, 3, true);
        let living = &pig.get_mob_entity().living_entity;
        let equipment = living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = tracked
            .insert_viewer(&viewer)
            .ok_or("New viewer")?
            .session();
        tracked.send_pairing_equipment(living, &viewer, session);
        drop(equipment);
        let helmet = ItemStack::new(1, &Item::IRON_HELMET);
        let apple = ItemStack::new(1, &Item::APPLE);
        let helmet_id = NetworkItemStackDescriptor::from(&helmet).id;
        let apple_id = NetworkItemStackDescriptor::from(&apple).id;
        assert_ne!(helmet_id, 0);
        assert_ne!(apple_id, 0);
        {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            equipment.put(&EquipmentSlot::HEAD, helmet.clone());
            equipment.put(&EquipmentSlot::OFF_HAND, apple.clone())
        };
        tracked.broadcast_equipment(
            living,
            &[
                (EquipmentSlot::HEAD, helmet),
                (EquipmentSlot::OFF_HAND, apple),
            ],
        );
        assert_eq!(
            tracker_bedrock_equipment_entries(&mut packets, tracked.entity_id)?,
            BedrockEquipmentEntries {
                armor: vec![[helmet_id, 0, 0, 0, 0]],
                offhand: vec![apple_id],
            }
        );

        // A silent clear cannot rely on a queued per-slot reconciliation.
        {
            let mut equipment = living
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            equipment.equipment.remove(&EquipmentSlot::HEAD);
            equipment.equipment.remove(&EquipmentSlot::OFF_HAND)
        };
        tracked.flush_pairing_equipment();
        assert_eq!(
            tracker_bedrock_equipment_entries(&mut packets, tracked.entity_id)?,
            BedrockEquipmentEntries {
                armor: vec![[0; 5]],
                offhand: vec![0],
            }
        );
        world.level.shutdown().await;
        Ok(())
    }
}
