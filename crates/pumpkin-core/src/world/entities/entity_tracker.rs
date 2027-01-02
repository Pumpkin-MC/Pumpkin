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

use std::cell::OnceCell;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{self, Relaxed},
};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use bytes::Bytes;
use crossbeam::atomic::AtomicCell;
use dashmap::DashMap;
use pumpkin_data::entity::EntityType;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::bedrock::client::CSetActorMotion;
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
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::codec::{var_uint::VarUInt, var_ulong::VarULong};
use pumpkin_protocol::java::client::play::{
    CEntityPositionSync, CEntityVelocity, CHeadRot, CMoveMinecartAlongTrack, CProjectilePower,
    CRemoveEntities, CSetEntityMetadata, CSetEquipment, CSetPassengers, CUpdateEntityPos,
    CUpdateEntityPosRot, CUpdateEntityRot, MinecartStep,
};
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::serial::{PacketRead, PacketWrite};
use pumpkin_protocol::{BClientPacket, ClientPacket, Packet, packet::MultiVersionJavaPacket};
use pumpkin_scheduler::{RegionContext, RegionRoute, RegionScheduler, SchedulerError};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{pack_degrees, position::chunk_section_from_pos};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use pumpkin_world::region::RegionMember;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::decoration::item_frame::ItemFrameEntity;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::net::ClientPlatform;
use crate::net::java::{BatchRecipients, JavaClient};
use crate::world::chunker::get_view_distance;
use crate::world::entities::PlayerRegistry;
use crate::world::{TickingChunks, World};

mod coverage;
mod movement;
mod spawn;
mod visibility;

/// Vanilla `ServerEntity.sendChanges`: framed maps are synced every 10 tracker ticks.
const ITEM_FRAME_MAP_UPDATE_INTERVAL: u32 = 10;

fn encode_pos(value: f64) -> i64 {
    (value * 4096.0 + 0.5).floor() as i64
}

// VecDeltaCodec rounds both endpoints so moves smaller than one step accumulate.
pub(crate) fn packed_delta(base: Vector3<f64>, pos: Vector3<f64>) -> Option<Vector3<i16>> {
    fn delta(from: f64, to: f64) -> Option<i16> {
        i16::try_from(encode_pos(to).checked_sub(encode_pos(from))?).ok()
    }
    Some(Vector3::new(
        delta(base.x, pos.x)?,
        delta(base.y, pos.y)?,
        delta(base.z, pos.z)?,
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

impl<'a> PlayerViewSnapshot<'a> {
    fn new(player: &'a Arc<Player>) -> Self {
        let entity = player.get_entity();
        Self {
            player,
            entity_id: entity.entity_id,
            pos: entity.pos.load(),
            watched: player.watched_section.load(),
            view_distance: get_view_distance(player).get() as i32,
        }
    }

    fn in_range(&self, pos: Vector3<f64>, range: u32, target: Option<&Player>) -> bool {
        let dx = self.pos.x - pos.x;
        let dz = self.pos.z - pos.z;
        let distance = f64::from((range as i32).min(self.view_distance) * 16);
        dx.mul_add(dx, dz * dz) <= distance * distance
            && target.is_none_or(|target| {
                target.gamemode.load() != GameMode::Spectator
                    || self.player.gamemode.load() == GameMode::Spectator
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BedrockUpdate {
    Hand(u8),
    Armor,
    Effect(i32),
    Link {
        vehicle: i64,
        rider: i64,
        replacement_role: Option<u8>,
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
            } => {
                id == pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID
                    && VarLong::read(&mut payload).is_ok_and(|id| id.0 == vehicle)
                    && VarLong::read(&mut payload).is_ok_and(|id| id.0 == rider)
                    && u8::read(&mut payload)
                        .is_ok_and(|kind| kind != 0 && Some(kind) != replacement_role)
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
        let viewers = tracked.bedrock_viewers();
        let mut pending = self.updates();
        pending.retain(|_, entry| entry.viewer.strong_count() > 0);
        let mut sends = Vec::new();
        for viewer in viewers {
            let id = viewer.player.gameprofile.id;
            let spawn_queued = viewer.bedrock_spawn_queued.load(Ordering::Acquire);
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

/// Identifies one pairing. A player can start tracking the same entity again
/// while packets from an earlier pairing are still waiting to be sent.
struct TrackingViewer {
    spawn_move_seq: AtomicU64,
    pairing: u64,
    bedrock_spawn_queued: AtomicBool,
    forgotten: AtomicBool,
    missing_equipment_snapshot: AtomicBool,
    missing_effects_snapshot: AtomicBool,
    player: Arc<Player>,
}

impl AsRef<Arc<ClientPlatform>> for TrackingViewer {
    fn as_ref(&self) -> &Arc<ClientPlatform> {
        &self.player.client
    }
}

// The entity ID is shared. Each connection still handles translation and packet observers.
type RemovalPacket = OnceCell<Option<Bytes>>;

#[derive(Default)]
struct Viewers {
    // A viewer can spawn from the new position before its delta reaches the existing viewers.
    latest_spawn_seq: u64,
    last_pairing: u64,
    players: FxHashMap<Uuid, Arc<TrackingViewer>>,
    audience: std::sync::OnceLock<Option<BatchRecipients<TrackingViewer>>>,
    covered_players: coverage::CoveredPlayers,
    membership: visibility::ViewerMembership,
    shared: crate::net::java::SharedRecipients,
    corrections: FxHashMap<Uuid, movement::PositionCorrection>,
    pairing_deferred: bool,
}

impl std::ops::Deref for Viewers {
    type Target = FxHashMap<Uuid, Arc<TrackingViewer>>;

    fn deref(&self) -> &Self::Target {
        &self.players
    }
}

impl Viewers {
    fn direct(&self) -> Option<&BatchRecipients<TrackingViewer>> {
        BatchRecipients::cached(&self.audience, self.values())
    }
}

/// Tracks one entity's viewers and the state used to compute its next update.
///
/// Changes in visibility go through [`Self::update_player`] or [`Self::update_players`]
/// so each new viewer receives the entity's initial state before later changes.
pub struct TrackedEntity {
    instance_id: u64,
    pub entity: Arc<dyn EntityBase>,
    pub entity_id: i32,
    pub tracking_range: u32,
    pub update_interval: u32,
    pub track_deltas: bool,
    seen_by: RwLock<Viewers>,
    player_packets: Option<Box<Mutex<spawn::PlayerSpawnPackets>>>,
    player_move_dirty: AtomicBool,
    player_move_lock: Mutex<()>,
    move_seq: AtomicU64,
    deferred_player_moves: AtomicBool,
    missing_pairing_snapshots: AtomicBool,
    retired: AtomicBool,
    /// Bedrock players in `seen_by`.
    bedrock_watchers: AtomicU32,
    pub last_section_pos: AtomicCell<Vector3<i32>>,
    pos_dirty: AtomicBool,
    refresh_view: AtomicBool,
    tick_count: AtomicU32,
    teleport_delay: AtomicU32,
    was_on_ground: AtomicBool,
    was_riding: AtomicBool,
    bedrock_pos: AtomicCell<Vector3<f64>>,
    /// Packed pitch, yaw, head yaw.
    bedrock_rot: AtomicCell<[u8; 3]>,
}

struct PendingPlayerMoveEncoded {
    seq: u64,
    java: Option<(Bytes, Option<Bytes>)>,
    bedrock: Option<pumpkin_protocol::bedrock::client::CMovePlayer>,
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
        // Vanilla `ServerEntity` ctor: sync state starts at the current values.
        base.last_sent_pos.store(pos);
        base.last_sent_velocity.store(base.velocity.load());
        base.last_sent_pitch.store(rot[0], Relaxed);
        base.last_sent_yaw.store(rot[1], Relaxed);
        base.last_sent_head_yaw.store(rot[2], Relaxed);
        let last_section_pos = chunk_section_from_pos(&base.block_pos.load());
        Self {
            instance_id: entity.get_entity().instance_id,
            player_packets: (entity.as_ref().type_id() == std::any::TypeId::of::<Player>())
                .then(Box::default),
            entity,
            entity_id,
            tracking_range: range,
            update_interval,
            track_deltas,
            seen_by: RwLock::default(),
            player_move_dirty: AtomicBool::new(false),
            player_move_lock: Mutex::new(()),
            move_seq: AtomicU64::new(0),
            deferred_player_moves: AtomicBool::new(false),
            missing_pairing_snapshots: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            bedrock_watchers: AtomicU32::new(0),
            last_section_pos: AtomicCell::new(last_section_pos),
            pos_dirty: AtomicBool::new(false),
            refresh_view: AtomicBool::new(false),
            tick_count: AtomicU32::new(0),
            teleport_delay: AtomicU32::new(0),
            was_on_ground: AtomicBool::new(on_ground),
            was_riding: AtomicBool::new(false),
            bedrock_pos: AtomicCell::new(bedrock_pos),
            bedrock_rot: AtomicCell::new(rot),
        }
    }

    #[must_use]
    pub fn has_bedrock_watchers(&self) -> bool {
        self.bedrock_watchers.load(Relaxed) > 0
    }

    pub(crate) fn mark_player_move_dirty(&self) {
        self.player_move_dirty.store(true, Ordering::Release);
    }

    pub(crate) fn sync_sent_player_transform(&self, entity: &Entity) {
        let _guard = self
            .player_move_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        entity.last_sent_pos.store(entity.pos.load());
        entity
            .last_sent_yaw
            .store(pack_degrees(entity.yaw.load()), Relaxed);
        entity
            .last_sent_pitch
            .store(pack_degrees(entity.pitch.load()), Relaxed);
        entity
            .last_sent_head_yaw
            .store(pack_degrees(entity.head_yaw.load()), Relaxed);
        self.was_on_ground
            .store(entity.on_ground.load(Relaxed), Relaxed);
        self.move_seq.fetch_add(1, Ordering::Release);
        self.player_move_dirty.store(false, Ordering::Release);
    }

    /// Coalesces moves against the position used by the last spawn or movement packet.
    #[expect(clippy::too_many_lines)]
    fn take_pending_player_move_encoded(&self, world: &World) -> Option<PendingPlayerMoveEncoded> {
        if !self.player_move_dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        let player = self.entity.get_player()?;
        let entity = self.entity.get_entity();
        let (
            pos,
            yaw,
            pitch,
            head,
            on_ground,
            dx,
            dy,
            dz,
            delta,
            pos_changed,
            rot_changed,
            head_changed,
            ground_changed,
            seq,
        ) = {
            let _guard = self
                .player_move_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let pos = entity.pos.load();
            let last_pos = entity.last_sent_pos.load();
            let yaw = pack_degrees(entity.yaw.load());
            let pitch = pack_degrees(entity.pitch.load());
            let head = pack_degrees(entity.head_yaw.load());
            let on_ground = entity.on_ground.load(Relaxed);

            let last_yaw = entity.last_sent_yaw.load(Relaxed);
            let last_pitch = entity.last_sent_pitch.load(Relaxed);
            let last_head = entity.last_sent_head_yaw.load(Relaxed);

            let is_passenger = entity.is_passenger();
            let delta = pos - last_pos;
            let dx = encode_pos(pos.x) - encode_pos(last_pos.x);
            let dy = encode_pos(pos.y) - encode_pos(last_pos.y);
            let dz = encode_pos(pos.z) - encode_pos(last_pos.z);
            // Riding players move via their vehicle; never emit position packets that fight
            // client-side seating, only sync `last_sent_pos` and broadcast look updates.
            let pos_changed = !is_passenger && (dx != 0 || dy != 0 || dz != 0);
            let rot_changed = yaw != last_yaw || pitch != last_pitch;
            let head_changed = head != last_head;
            let ground_changed =
                !is_passenger && on_ground != self.was_on_ground.swap(on_ground, Relaxed);

            if !pos_changed && !rot_changed && !head_changed && !ground_changed {
                if is_passenger {
                    entity.last_sent_pos.store(pos);
                }
                return None;
            }

            entity.last_sent_pos.store(pos);
            entity.last_sent_yaw.store(yaw, Relaxed);
            entity.last_sent_pitch.store(pitch, Relaxed);
            entity.last_sent_head_yaw.store(head, Relaxed);
            let seq = self.move_seq.fetch_add(1, Ordering::Release) + 1;
            (
                pos,
                yaw,
                pitch,
                head,
                on_ground,
                dx,
                dy,
                dz,
                delta,
                pos_changed,
                rot_changed,
                head_changed,
                ground_changed,
                seq,
            )
        };

        let entity_id = entity.entity_id;
        let packed = (i16::try_from(dx), i16::try_from(dy), i16::try_from(dz));
        let needs_abs = pos_changed
            && (delta.length_squared() >= 64.0 || !matches!(packed, (Ok(_), Ok(_), Ok(_))));
        if needs_abs {
            let rotation =
                (rot_changed || head_changed).then(|| CHeadRot::new(entity_id.into(), head));
            self.send_player_move(
                world,
                &CEntityPositionSync::new(
                    entity_id.into(),
                    pos,
                    Vector3::default(),
                    entity.yaw.load(),
                    entity.pitch.load(),
                    entity.head_yaw.load(),
                    on_ground,
                ),
                rotation.as_ref(),
            );
            self.send_bedrock_position_sync(player, world, on_ground);
            return None;
        }

        let bedrock = self.has_bedrock_watchers().then(|| {
            player.bedrock_move_packet(
                pumpkin_protocol::bedrock::client::CMovePlayer::MODE_NORMAL,
                on_ground,
                0,
            )
        });

        let java = if self
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
        {
            None
        } else {
            let head_bytes = (rot_changed || head_changed)
                .then(|| JavaClient::encode_packet(&CHeadRot::new(entity_id.into(), head)).ok())
                .flatten();
            let body_bytes = if pos_changed && let (Ok(px), Ok(py), Ok(pz)) = packed {
                let delta_i16 = Vector3::new(px, py, pz);
                if rot_changed {
                    JavaClient::encode_packet(&CUpdateEntityPosRot::new(
                        entity_id.into(),
                        delta_i16,
                        yaw,
                        pitch,
                        on_ground,
                    ))
                    .ok()
                } else {
                    JavaClient::encode_packet(&CUpdateEntityPos::new(
                        entity_id.into(),
                        delta_i16,
                        on_ground,
                    ))
                    .ok()
                }
            } else if rot_changed || ground_changed {
                JavaClient::encode_packet(&CUpdateEntityRot::new(
                    entity_id.into(),
                    yaw,
                    pitch,
                    on_ground,
                ))
                .ok()
            } else {
                None
            };

            match (body_bytes, head_bytes) {
                (Some(first), second) => Some((first, second)),
                (None, Some(first)) => Some((first, None)),
                (None, None) => None,
            }
        };

        if java.is_none() && bedrock.is_none() {
            return None;
        }
        Some(PendingPlayerMoveEncoded { seq, java, bedrock })
    }

    pub(crate) fn send_pending_player_move(&self, world: &World) {
        let Some(pending) = self.take_pending_player_move_encoded(world) else {
            return;
        };
        if let Some((first, second)) = &pending.java {
            self.send_encoded_player_move(world, Some(pending.seq), first, second.as_ref());
        }
        if let Some(bedrock) = &pending.bedrock {
            self.send_to_tracking_players_bedrock(bedrock, world);
        }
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
        self.send_bedrock_move(entity, world);
        let tick = self.tick_count.fetch_add(1, Relaxed);
        if tick.is_multiple_of(ITEM_FRAME_MAP_UPDATE_INTERVAL)
            && let Some(frame) = self.entity.cast_any().downcast_ref::<ItemFrameEntity>()
        {
            frame.send_map_data(world);
        }
        let needs_sync = entity.velocity_dirty.swap(false, Ordering::SeqCst);
        // Head yaw stays live every tick, only position/rotation sync is throttled.
        if tick.is_multiple_of(self.update_interval.max(1))
            || needs_sync
            || entity.synched_data.is_dirty()
        {
            let yaw = pack_degrees(entity.yaw.load());
            let pitch = pack_degrees(entity.pitch.load());
            let rot_changed = yaw != entity.last_sent_yaw.load(Relaxed)
                || pitch != entity.last_sent_pitch.load(Relaxed);

            if self.entity.is_passenger() {
                if rot_changed {
                    self.send_move(entity, MoveSync::Rot, yaw, pitch, world);
                    entity.last_sent_yaw.store(yaw, Relaxed);
                    entity.last_sent_pitch.store(pitch, Relaxed);
                }
                entity.last_sent_pos.store(self.entity.tracking_position());
                entity.send_dirty_entity_data();
                self.was_riding.store(true, Relaxed);
            } else if let Some(steps) = self.entity.minecart_lerp_steps() {
                self.send_minecart_steps(entity, steps, tick, rot_changed, world);
                entity.last_sent_yaw.store(yaw, Relaxed);
                entity.last_sent_pitch.store(pitch, Relaxed);
            } else {
                let pos = self.entity.tracking_position();
                let sync = self.pick_move(entity, pos, tick, rot_changed);
                if needs_sync || self.track_deltas || entity.is_fall_flying() {
                    self.send_motion(entity, world, self.entity.projectile_acceleration_power());
                }
                if let Some(sync) = sync {
                    self.send_move(entity, sync, yaw, pitch, world);
                }
                entity.send_dirty_entity_data();
                if let Some(sync) = sync {
                    if sync.sends_position() {
                        entity.last_sent_pos.store(pos);
                    }
                    if sync.sends_rotation() {
                        entity.last_sent_yaw.store(yaw, Relaxed);
                        entity.last_sent_pitch.store(pitch, Relaxed);
                    }
                }
                self.was_riding.store(false, Relaxed);
            }
        }

        // Vanilla `ServerEntity.sendChanges`: after the needsSync block, `syncVelocity`
        // (`hurtMarked`) sends motion to tracking players (and self, for players).
        if entity.sync_velocity.swap(false, Ordering::SeqCst) {
            self.send_motion(entity, world, None);
        }

        // Java `CHeadRot` is per-tick. Bedrock watchers of this entity get head yaw from
        // `send_bedrock_move` (`MoveActorDelta` HAS_HEAD_YAW), not from this packet.
        let head_yaw = pack_degrees(entity.head_yaw.load());
        if head_yaw != entity.last_sent_head_yaw.load(Relaxed) {
            self.send_to_tracking_players(&CHeadRot::new(VarInt(self.entity_id), head_yaw), world);
            entity.last_sent_head_yaw.store(head_yaw, Relaxed);
        }
    }

    fn pick_move(
        &self,
        entity: &Entity,
        pos: Vector3<f64>,
        tick: u32,
        rot_changed: bool,
    ) -> Option<MoveSync> {
        let teleport_delay = self.teleport_delay.fetch_add(1, Relaxed) + 1;
        let base = entity.last_sent_pos.load();
        let send_pos = (pos - base).length_squared() >= f64::from(7.629_394_5e-6f32)
            || tick.is_multiple_of(60);
        let delta = packed_delta(base, pos);
        let on_ground = entity.on_ground.load(Relaxed);
        let is_arrow = [
            &EntityType::ARROW,
            &EntityType::SPECTRAL_ARROW,
            &EntityType::TRIDENT,
        ]
        .contains(&entity.entity_type);

        match delta {
            Some(delta)
                if !entity.requires_precise_position.load(Relaxed)
                    && teleport_delay <= 400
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
            _ => {
                self.was_on_ground.store(on_ground, Relaxed);
                self.teleport_delay.store(0, Relaxed);
                Some(MoveSync::Absolute)
            }
        }
    }

    /// Vanilla `handleMinecartPosRot`: experimental carts move along their track steps.
    fn send_minecart_steps(
        &self,
        entity: &Entity,
        steps: &Mutex<Vec<MinecartStep>>,
        tick: u32,
        rot_changed: bool,
        world: &World,
    ) {
        entity.send_dirty_entity_data();
        let pos = entity.pos.load();
        let steps = std::mem::take(&mut *steps.lock().unwrap_or_else(PoisonError::into_inner));
        let id = VarInt(self.entity_id);
        if steps.is_empty() {
            let velocity = entity.velocity.load();
            // Vanilla never updates `lastSentMovement` here.
            let velocity_changed =
                velocity.squared_distance_to_vec(&entity.last_sent_velocity.load()) > 1.0e-7;
            let pos_changed = (pos - entity.last_sent_pos.load()).length_squared()
                >= f64::from(7.629_394_5e-6f32);
            if pos_changed || tick.is_multiple_of(60) || rot_changed || velocity_changed {
                let step = MinecartStep {
                    position: pos,
                    movement: velocity,
                    yaw: entity.yaw.load(),
                    pitch: entity.pitch.load(),
                    weight: 1.0,
                };
                self.send_to_tracking_players(&CMoveMinecartAlongTrack::new(id, &[step]), world);
            }
        } else {
            self.send_to_tracking_players(&CMoveMinecartAlongTrack::new(id, &steps), world);
        }
        entity.last_sent_pos.store(pos);
    }

    fn send_motion(&self, entity: &Entity, world: &World, projectile_power: Option<f64>) {
        let velocity = entity.velocity.load();
        if entity.velocity_changed_since_sent() {
            entity.last_sent_velocity.store(velocity);
            let motion = CEntityVelocity::new(VarInt(self.entity_id), velocity);
            let bedrock_motion = CSetActorMotion {
                target_runtime_id: VarULong(self.entity_id as u64),
                motion: velocity.to_f32_lossy(),
                tick: VarULong(0),
            };
            if let Some(power) = projectile_power {
                self.send_projectile_motion(&motion, power);
                self.send_to_tracking_players_bedrock(&bedrock_motion, world);
            } else {
                self.send_to_tracking_players_editioned(&motion, &bedrock_motion, world);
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

    /// Java only -> Bedrock uses [`Self::send_bedrock_move`].
    fn send_move(&self, entity: &Entity, sync: MoveSync, yaw: u8, pitch: u8, world: &World) {
        let on_ground = entity.on_ground.load(Relaxed);
        let id = VarInt(self.entity_id);
        match sync {
            MoveSync::Pos(delta) => {
                self.send_to_tracking_players(&CUpdateEntityPos::new(id, delta, on_ground), world);
            }
            MoveSync::Rot => {
                self.send_to_tracking_players(
                    &CUpdateEntityRot::new(id, yaw, pitch, on_ground),
                    world,
                );
            }
            MoveSync::PosRot(delta) => self.send_to_tracking_players(
                &CUpdateEntityPosRot::new(id, delta, yaw, pitch, on_ground),
                world,
            ),
            MoveSync::Absolute => {
                let head_yaw = entity.head_yaw.load();
                self.send_to_tracking_players(
                    &CEntityPositionSync::new(
                        id,
                        self.entity.tracking_position(),
                        entity.velocity.load(),
                        entity.yaw.load(),
                        entity.pitch.load(),
                        head_yaw,
                        on_ground,
                    ),
                    world,
                );
                entity
                    .last_sent_head_yaw
                    .store(pack_degrees(head_yaw), Relaxed);
            }
        }
    }

    /// Bedrock -> every tick, only changed fields.
    fn send_bedrock_move(&self, entity: &Entity, world: &World) {
        let pos = self.entity.bedrock_pos();
        let rot = [
            pack_degrees(entity.pitch.load()),
            pack_degrees(entity.yaw.load()),
            pack_degrees(entity.head_yaw.load()),
        ];
        let last_pos = self.bedrock_pos.load();
        let last_rot = self.bedrock_rot.load();

        let mut flags = 0;
        if !self.entity.is_passenger() {
            for (now, last, flag) in [
                (pos.x, last_pos.x, MOVE_ACTOR_DELTA_FLAG_HAS_X),
                (pos.y, last_pos.y, MOVE_ACTOR_DELTA_FLAG_HAS_Y),
                (pos.z, last_pos.z, MOVE_ACTOR_DELTA_FLAG_HAS_Z),
            ] {
                if (now as f32).to_bits() != (last as f32).to_bits() {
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
            if rot[i] != last_rot[i] {
                flags |= flag;
            }
        }
        if flags == 0 {
            return;
        }

        if flags
            & (MOVE_ACTOR_DELTA_FLAG_HAS_X
                | MOVE_ACTOR_DELTA_FLAG_HAS_Y
                | MOVE_ACTOR_DELTA_FLAG_HAS_Z)
            != 0
        {
            self.bedrock_pos.store(pos);
        }
        self.bedrock_rot.store(rot);
        if !self.has_bedrock_watchers() {
            return;
        }
        if entity.on_ground.load(Relaxed) {
            flags |= MOVE_ACTOR_DELTA_FLAG_ON_GROUND;
        }
        self.send_to_tracking_players_bedrock(
            &CMoveActorDelta::new(
                VarULong(self.entity_id as u64),
                flags,
                pos.x as f32,
                pos.y as f32,
                pos.z as f32,
                rot[0],
                rot[1],
                rot[2],
            ),
            world,
        );
    }

    fn collect_max_passenger_range(entity: &Arc<dyn EntityBase>, max_range: &mut u32) {
        if let Ok(passengers) = entity.get_entity().passengers.try_lock() {
            for passenger in passengers.iter() {
                let passenger_range = passenger.get_entity().entity_type.client_tracking_range;
                if passenger_range > *max_range {
                    *max_range = passenger_range;
                }
                Self::collect_max_passenger_range(passenger, max_range);
            }
        }
    }

    #[must_use]
    pub fn get_effective_range(&self) -> u32 {
        let mut effective_range = self.tracking_range;
        Self::collect_max_passenger_range(&self.entity, &mut effective_range);
        effective_range
    }

    pub fn update_player(&self, player: &Arc<Player>, _world: &World) {
        self.update_viewers(
            self.entity.get_entity().chunk_pos.load(),
            std::iter::once(PlayerViewSnapshot::new(player)),
            true,
            None,
        );
    }

    pub fn update_players(&self, players: &[Arc<Player>], _world: &World) {
        self.update_viewers(
            self.entity.get_entity().chunk_pos.load(),
            players.iter().map(PlayerViewSnapshot::new),
            true,
            None,
        );
    }

    fn update_viewers<'a>(
        &self,
        chunk: Vector2<i32>,
        mut players: impl Iterator<Item = PlayerViewSnapshot<'a>>,
        chunk_changed: bool,
        changes: Option<visibility::VisibilityChanges<'_>>,
    ) {
        let target = self.entity.get_player();
        let removal = RemovalPacket::new();
        let mut changes = changes.filter(|c| c.chunk == chunk);
        let mut state = changes.as_ref().map(|c| c.state);
        let mut viewers = None;
        loop {
            let skip = if let Some(changes) = &mut changes {
                let current = viewers.get_or_insert_with(|| {
                    self.seen_by.read().unwrap_or_else(PoisonError::into_inner)
                });
                let Some(skip) = changes.skip(current, target) else {
                    break;
                };
                skip
            } else {
                0
            };
            let Some(snap) = players.nth(skip) else {
                break;
            };
            if snap.entity_id == self.entity_id {
                continue;
            }
            let mut visible = snap.watched.is_within_distance(chunk.x, chunk.y);
            if visible {
                let (pos, range) = *state.get_or_insert_with(|| {
                    drop(viewers.take());
                    (
                        self.entity.get_entity().pos.load(),
                        self.get_effective_range(),
                    )
                });
                visible = snap.in_range(pos, range, target);
            }
            // Release the read lock before checking a queue or calling a packet observer.
            if !visible || !chunk_changed {
                let current = viewers.get_or_insert_with(|| {
                    self.seen_by.read().unwrap_or_else(PoisonError::into_inner)
                });
                if current.contains_key(&snap.player.gameprofile.id) == visible {
                    continue;
                }
            }
            drop(viewers.take());
            if visible
                && snap
                    .player
                    .chunk_sender
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_chunk_ready(&chunk)
            {
                if (!chunk_changed || !self.is_seen_by(&snap.player.gameprofile.id))
                    && let Some(viewer) = self.insert_viewer_if(snap.player, || {
                        // A previous spawn callback may have moved the viewer to another world.
                        TrackingBatch::current_player(
                            &self.entity.get_entity().world.load(),
                            snap.player,
                        )
                    })
                {
                    self.send_pairing(&viewer);
                }
            } else {
                self.remove_pairing(snap.player, &removal);
            }
        }
    }

    pub fn add_pairing(&self, player: &Arc<Player>) {
        if let Some(viewer) = self.insert_viewer(player) {
            self.send_pairing(&viewer);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn send_pairing(&self, viewer: &Arc<TrackingViewer>) {
        let player = &viewer.player;
        // Spawning an entity or restoring a vehicle can register a packet handler mid-pairing.
        // Check again before queuing even a cached packet.
        let server = player
            .client
            .java()
            .filter(|client| client.version.load() == CURRENT_MC_VERSION)
            .and_then(|_| player.world().server.upgrade());
        let direct = || {
            server.as_ref().is_some_and(|server| {
                !server
                    .plugin_manager
                    .has_handlers::<crate::plugin::server::packet::PacketSentEvent>()
            })
        };
        let packets = || self.player_packets.as_deref().filter(|_| direct());
        let lock_if_current = || self.lock_current_viewer(viewer);
        let filter_stale = |extra: Bytes| (!self.is_bedrock_pairing_actor(&extra)).then_some(extra);
        let mut enqueue = |data: Bytes| match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Some(_guard) = lock_if_current() {
                    if direct() {
                        client.enqueue_unobserved_update(&data, None);
                    } else {
                        self.enqueue_java_pairing(client, viewer, data, None);
                    }
                }
            }
            ClientPlatform::Bedrock(client) => {
                if lock_if_current().is_some() {
                    let spawn = self.entity.get_entity().entity_type == &EntityType::WARDEN
                        && self.is_bedrock_actor_spawn(&data);
                    let queued = client.try_enqueue_with_replacement(
                        data,
                        lock_if_current,
                        |extra| spawn && self.is_bedrock_actor_spawn(extra),
                        filter_stale,
                    );
                    if spawn && queued {
                        viewer.bedrock_spawn_queued.store(true, Ordering::Release);
                    }
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        };
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                // Queue the spawn before a movement delta can use its position as a baseline.
                let _movement = self.entity.get_player().map(|_| {
                    self.player_move_lock
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                });
                if let Some(packets) = packets() {
                    crate::entity::send_java_spawn(
                        self.entity.as_ref(),
                        client,
                        &mut enqueue,
                        |spawn| {
                            packets
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .encode(spawn)
                        },
                    );
                } else {
                    self.entity.send_java_spawn_packets(client, &mut enqueue);
                }
                viewer
                    .spawn_move_seq
                    .store(self.move_seq.load(Ordering::Acquire), Ordering::Release);
            }
            ClientPlatform::Bedrock(client) => {
                let target_player = self.entity.get_player();
                let entries = &client.temporary_list_entries;
                let mut owner = None;
                self.entity.send_bedrock_spawn_packets(client, &mut |data| {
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
                                    Self::without_list_entry(extra, uuid, CPlayerList::ACTION_ADD)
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
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
        if lock_if_current().is_none() {
            return;
        }
        player.try_restore_vehicle(&self.entity);

        let target = self.entity.get_player();
        let mut has_skin = false;
        let metadata = player.client.java().and_then(|_| {
            self.entity
                .get_entity()
                .synched_data
                .pack_non_default(CURRENT_MC_VERSION, |tracked| {
                    has_skin |=
                        tracked == pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION;
                })
        });
        if let Some(target_player) = target {
            let skin_parts = target_player.config.load().skin_parts;
            let target_entity = target_player.get_entity();
            let target_id = target_entity.entity_id;

            if let ClientPlatform::Java(client) = player.client.as_ref() {
                let head =
                    || (target_entity.head_yaw.load() * 256.0 / 360.0).rem_euclid(256.0) as u8;
                let prepared = packets().and_then(|cache| {
                    cache
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .appearance(target_id, skin_parts, head())
                });
                if let Some((skin, rotation)) = prepared {
                    if let Some(_guard) = lock_if_current() {
                        if has_skin {
                            client.enqueue_unobserved_update(&rotation, None);
                        } else {
                            client.enqueue_unobserved_update(&skin, Some(&rotation));
                        }
                    }
                } else {
                    if !has_skin
                        && let Ok(data) =
                            client.serialize_packet(&spawn::skin(target_id, skin_parts))
                    {
                        enqueue(data);
                    }
                    if let Ok(data) =
                        client.serialize_packet(&CHeadRot::new(target_id.into(), head()))
                    {
                        enqueue(data);
                    }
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
            && let Some(non_default) = metadata
        {
            let packet = CSetEntityMetadata::new(self.entity_id.into(), non_default);
            if let Ok(packet_data) = client.serialize_packet(&packet) {
                enqueue(packet_data);
            }
        }

        if let Some(living) = self.entity.get_living_entity() {
            match player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    // Acquire the viewer before equipment or effects on both platforms.
                    let Some(_viewer) = lock_if_current() else {
                        return;
                    };
                    if let Some(target) = target {
                        self.send_java_player_equipment(viewer, client, target);
                    } else if let Ok(gear) = living.entity_equipment.try_lock() {
                        let equipment: Vec<_> = gear
                            .equipment
                            .iter()
                            .filter(|(_, stack)| !stack.is_empty())
                            .map(|(slot, stack)| {
                                (
                                    slot.discriminant(),
                                    ItemStackSerializer::from(stack.clone()),
                                )
                            })
                            .collect();
                        if !equipment.is_empty()
                            && let Ok(data) = client.serialize_packet(&CSetEquipment::new(
                                self.entity_id.into(),
                                equipment,
                            ))
                        {
                            self.enqueue_java_pairing(client, viewer, data, None);
                        }
                    } else {
                        viewer
                            .missing_equipment_snapshot
                            .store(true, Ordering::Release);
                        self.missing_pairing_snapshots
                            .store(true, Ordering::Release);
                    }
                    if let Ok(effects) = living.active_effects.try_lock() {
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
                    } else {
                        viewer
                            .missing_effects_snapshot
                            .store(true, Ordering::Release);
                        self.missing_pairing_snapshots
                            .store(true, Ordering::Release);
                    }
                }
                ClientPlatform::Bedrock(client) => {
                    self.send_bedrock_equipment(viewer, client, living);
                    self.send_bedrock_effects(viewer, client, living);
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        let entity = self.entity.get_entity();
        self.send_pairing_passengers(viewer, entity);
        if let Some(vehicle) = entity.get_vehicle() {
            self.send_pairing_passengers(viewer, vehicle.get_entity());
        }
    }

    fn flush_missing_pairing_snapshots(&self) {
        if !self.missing_pairing_snapshots.load(Ordering::Acquire) {
            return;
        }
        let Some(living) = self.entity.get_living_entity() else {
            self.missing_pairing_snapshots
                .store(false, Ordering::Release);
            return;
        };
        self.missing_pairing_snapshots
            .store(false, Ordering::Release);
        let viewers: Vec<Arc<TrackingViewer>> = {
            let seen_by = self
                .seen_by
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            seen_by
                .values()
                .filter(|viewer| {
                    viewer.missing_equipment_snapshot.load(Ordering::Acquire)
                        || viewer.missing_effects_snapshot.load(Ordering::Acquire)
                })
                .cloned()
                .collect()
        };
        for viewer in &viewers {
            let need_equipment = viewer
                .missing_equipment_snapshot
                .swap(false, Ordering::AcqRel);
            let need_effects = viewer
                .missing_effects_snapshot
                .swap(false, Ordering::AcqRel);
            match viewer.player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    let Some(_guard) = self.lock_current_viewer(viewer) else {
                        continue;
                    };
                    if need_equipment {
                        if let Some(player) = self.entity.get_player() {
                            self.send_java_player_equipment(viewer, client, player);
                        } else if let Ok(gear) = living.entity_equipment.try_lock() {
                            let equipment: Vec<_> = gear
                                .equipment
                                .iter()
                                .filter(|(_, stack)| !stack.is_empty())
                                .map(|(slot, stack)| {
                                    (
                                        slot.discriminant(),
                                        ItemStackSerializer::from(stack.clone()),
                                    )
                                })
                                .collect();
                            if !equipment.is_empty()
                                && let Ok(data) = client.serialize_packet(&CSetEquipment::new(
                                    self.entity_id.into(),
                                    equipment,
                                ))
                            {
                                self.enqueue_java_pairing(client, viewer, data, None);
                            }
                        } else {
                            viewer
                                .missing_equipment_snapshot
                                .store(true, Ordering::Release);
                            self.missing_pairing_snapshots
                                .store(true, Ordering::Release);
                        }
                    }
                    if need_effects {
                        if let Ok(effects) = living.active_effects.try_lock() {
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
                        } else {
                            viewer
                                .missing_effects_snapshot
                                .store(true, Ordering::Release);
                            self.missing_pairing_snapshots
                                .store(true, Ordering::Release);
                        }
                    }
                }
                ClientPlatform::Bedrock(client) => {
                    if need_equipment {
                        self.send_bedrock_equipment(viewer, client, living);
                    }
                    if need_effects {
                        self.send_bedrock_effects(viewer, client, living);
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }
    }

    fn rider_role(mut ids: impl Iterator<Item = i32>, rider: i64) -> Option<u8> {
        ids.position(|id| i64::from(id) == rider)
            .map(|index| if index == 0 { 1 } else { 2 })
    }

    // A dismount only unlinks the departing rider. Reobserve one changed role,
    // after any independent extras from the stale attempt. Never retry cancellation.
    fn send_rider_role(role: u8, mut send: impl FnMut(u8) -> Option<(u8, bool)>) {
        if let Some((current, true)) = send(role)
            && current != role
        {
            let _ = send(current);
        }
    }

    fn send_pairing_passengers(&self, viewer: &Arc<TrackingViewer>, vehicle: &Entity) {
        use pumpkin_protocol::bedrock::client::CSetActorLink;
        let rider_side = vehicle.entity_id != self.entity_id;
        match viewer.player.client.as_ref() {
            ClientPlatform::Java(client) => {
                // Java observers run on the writer. Order this snapshot before any dismount.
                let Some(_guard) = self.lock_current_viewer(viewer) else {
                    return;
                };
                let Ok(passengers) = vehicle.passengers.try_lock() else {
                    return;
                };
                let ids: Vec<_> = passengers
                    .iter()
                    .map(|p| VarInt(p.get_entity().entity_id))
                    .collect();
                if !ids.is_empty()
                    && (!rider_side || ids.contains(&VarInt(self.entity_id)))
                    && let Ok(data) = client
                        .serialize_packet(&CSetPassengers::new(VarInt(vehicle.entity_id), &ids))
                {
                    self.enqueue_java_pairing(client, viewer, data, None);
                }
            }
            ClientPlatform::Bedrock(client) => {
                for link in vehicle.bedrock_actor_links() {
                    let rider = link.rider_unique_id.0;
                    if rider_side && rider != i64::from(self.entity_id) {
                        continue;
                    }
                    let mut packet = CSetActorLink { link };
                    Self::send_rider_role(packet.link.link_type, |role| {
                        packet.link.link_type = role;
                        let data = client.serialize_packet(&packet).ok()?;
                        let mut observed = None;
                        self.enqueue_bedrock_update(
                            viewer,
                            client,
                            data,
                            &vehicle.passengers,
                            |passengers, primary| {
                                let accepted = primary.is_some();
                                let ids = passengers.iter().map(|p| p.get_entity().entity_id);
                                observed =
                                    Self::rider_role(ids, rider).map(|current| (current, accepted));
                                if observed.is_some_and(|(current, _)| current == role) {
                                    return None;
                                }
                                // An accepted primary gets a retry. A cancelled one may
                                // already have a replacement for the new seat.
                                Some(BedrockUpdate::Link {
                                    vehicle: i64::from(vehicle.entity_id),
                                    rider,
                                    replacement_role: observed.and_then(|(current, accepted)| {
                                        (!accepted).then_some(current)
                                    }),
                                })
                            },
                        );
                        observed
                    });
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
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

    fn send_bedrock_equipment(
        &self,
        viewer: &Arc<TrackingViewer>,
        client: &crate::net::bedrock::BedrockClient,
        living: &crate::entity::living::LivingEntity,
    ) {
        use pumpkin_data::data_component_impl::EquipmentSlot;
        use pumpkin_data::item_stack::ItemStack;
        let Ok(guard) = living.entity_equipment.try_lock() else {
            viewer
                .missing_equipment_snapshot
                .store(true, Ordering::Release);
            self.missing_pairing_snapshots
                .store(true, Ordering::Release);
            return;
        };
        let gear = guard.clone();
        drop(guard);
        let send = |data, update, slots: &[EquipmentSlot]| {
            self.enqueue_bedrock_update(
                viewer,
                client,
                data,
                &living.entity_equipment,
                |current, _| {
                    slots
                        .iter()
                        .any(|slot| {
                            let old = gear.equipment.get(slot).unwrap_or(ItemStack::EMPTY);
                            let new = current.equipment.get(slot).unwrap_or(ItemStack::EMPTY);
                            old.uid != new.uid || !old.are_equal(new)
                        })
                        .then_some(update)
                },
            );
        };
        for (slot, container_id) in [
            (EquipmentSlot::MAIN_HAND, 0),
            (EquipmentSlot::OFF_HAND, 119),
        ] {
            let stack = gear.equipment.get(&slot).unwrap_or(ItemStack::EMPTY);
            if !stack.is_empty()
                && let Ok(data) =
                    client.serialize_packet(&living.bedrock_hand_packet(stack, container_id))
            {
                send(data, BedrockUpdate::Hand(container_id), &[slot]);
            }
        }
        let armor = [
            EquipmentSlot::HEAD,
            EquipmentSlot::CHEST,
            EquipmentSlot::LEGS,
            EquipmentSlot::FEET,
            EquipmentSlot::BODY,
        ];
        if armor.iter().any(|slot| {
            gear.equipment
                .get(slot)
                .is_some_and(|stack| !stack.is_empty())
        }) && let Ok(data) =
            client.serialize_packet(&living.bedrock_armor_from_equipment(&gear, &[]))
        {
            send(data, BedrockUpdate::Armor, &armor);
        }
    }

    fn send_bedrock_effects(
        &self,
        viewer: &Arc<TrackingViewer>,
        client: &crate::net::bedrock::BedrockClient,
        living: &crate::entity::living::LivingEntity,
    ) {
        use pumpkin_protocol::bedrock::client::CMobEffect;
        for (effect, identity) in living.bedrock_pairing_effects() {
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

    // A cancelled AddActor may be replaced by an observer. Neither motion
    // nor a spawn for another actor makes this viewer ready for metadata.
    fn is_bedrock_actor_spawn(&self, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::bedrock::client::CAddActor;

        VarUInt::read(&mut payload).is_ok_and(|id| id.0 as i32 == CAddActor::PACKET_ID)
            && VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(self.entity_id))
            && VarULong::read(&mut payload).is_ok_and(|id| id.0 == self.entity_id as u64)
    }

    fn is_bedrock_pairing_actor(&self, mut payload: &[u8]) -> bool {
        use pumpkin_protocol::bedrock::client::{
            CAddActor, CAddItemActor, CAddPlayer, CMobEffect,
            mob_armor_equipment::CMobArmorEquipment, mob_equipment::CMobEquipment,
        };
        let Ok(id) = VarUInt::read(&mut payload) else {
            return false;
        };
        let id = id.0 as i32;
        if id == pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID {
            let actor = i64::from(self.entity_id);
            return (0..2).any(|_| VarLong::read(&mut payload).is_ok_and(|id| id.0 == actor));
        }
        if id == CRemoveActor::PACKET_ID {
            return VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(self.entity_id));
        }
        if id == CAddPlayer::PACKET_ID {
            return self.entity.get_player().is_some_and(|player| {
                Uuid::read(&mut payload).is_ok_and(|uuid| uuid == player.gameprofile.id)
            });
        }
        if id == CAddActor::PACKET_ID || id == CAddItemActor::PACKET_ID {
            return VarLong::read(&mut payload).is_ok_and(|id| id.0 == i64::from(self.entity_id));
        }
        if id == CVibrationSignal::PACKET_ID {
            return CVibrationSignal::actor_target(payload) == Some(i64::from(self.entity_id));
        }
        [
            pumpkin_protocol::bedrock::server::actor_event::SActorEvent::PACKET_ID,
            pumpkin_protocol::bedrock::client::CMovePlayer::PACKET_ID,
            pumpkin_protocol::bedrock::client::CMoveActorAbsolute::PACKET_ID,
            CMoveActorDelta::PACKET_ID,
            CSetActorMotion::PACKET_ID,
            CSetActorData::PACKET_ID,
            CMobEffect::PACKET_ID,
            CMobEquipment::PACKET_ID,
            CMobArmorEquipment::PACKET_ID,
        ]
        .contains(&id)
            && VarULong::read(&mut payload).is_ok_and(|id| id.0 == self.entity_id as u64)
    }

    fn lock_pairing_transitions(&self) -> std::sync::MutexGuard<'_, ()> {
        self.entity
            .get_entity()
            .tracking_pairing_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    // Called under the transition lock. Java events run later on the writer.
    fn begin_removal(&self, player: &Player, removal: &RemovalPacket) -> bool {
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                if let Some(data) = removal.get_or_init(|| {
                    JavaClient::encode_packet(&CRemoveEntities::new(&[self.entity_id.into()])).ok()
                }) {
                    // A spawn callback can register a packet handler between removals.
                    if client.version.load() == CURRENT_MC_VERSION
                        && !player.world().observes_packets()
                    {
                        client.enqueue_unobserved_update(data, None);
                    } else {
                        client.try_enqueue_packet(data.clone());
                    }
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
            self.bedrock_watchers.store(0, Relaxed);
            viewers.changed();
            viewers.corrections.clear();
            std::mem::take(&mut viewers.players)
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
        self.remove_pairing(player, &RemovalPacket::new());
    }

    fn remove_pairing(&self, player: &Player, removal: &RemovalPacket) {
        let transition = self.lock_pairing_transitions();
        if self.remove_viewer(player, false) && self.begin_removal(player, removal) {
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
        if let Entry::Occupied(entry) = viewers.players.entry(player.gameprofile.id)
            && std::ptr::eq(entry.get().player.as_ref(), player)
        {
            if player.client.bedrock().is_some() {
                self.bedrock_watchers.fetch_sub(1, Relaxed);
            }
            let viewer = entry.remove();
            viewers.corrections.remove(&player.gameprofile.id);
            viewers.pairing_changed(&viewer.player, false);
            if forget {
                viewer.forgotten.store(true, Ordering::Release);
            }
            true
        } else {
            false
        }
    }

    fn insert_viewer(&self, player: &Arc<Player>) -> Option<Arc<TrackingViewer>> {
        self.insert_viewer_if(player, || true)
    }

    fn insert_viewer_if(
        &self,
        player: &Arc<Player>,
        current: impl FnOnce() -> bool,
    ) -> Option<Arc<TrackingViewer>> {
        use std::collections::hash_map::Entry;

        let _transition = self.lock_pairing_transitions();
        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        if viewers.pairing_deferred {
            return None;
        }
        if self.retired.load(Relaxed) || self.entity.get_entity().is_removed() || !current() {
            return None;
        }
        let pairing = viewers.last_pairing + 1;
        let Entry::Vacant(entry) = viewers.players.entry(player.gameprofile.id) else {
            return None;
        };
        let viewer = Arc::new(TrackingViewer {
            spawn_move_seq: AtomicU64::new(if player.client.java().is_some() {
                u64::MAX
            } else {
                0
            }),
            pairing,
            bedrock_spawn_queued: AtomicBool::new(false),
            forgotten: AtomicBool::new(false),
            missing_equipment_snapshot: AtomicBool::new(false),
            missing_effects_snapshot: AtomicBool::new(false),
            player: player.clone(),
        });
        entry.insert(viewer.clone());
        viewers.last_pairing = pairing;
        viewers.latest_spawn_seq = u64::MAX;
        viewers.pairing_changed(player, true);
        if let Some(client) = player.client.bedrock() {
            self.bedrock_watchers.fetch_add(1, Relaxed);
            if client.pending_actor_removals().contains(&self.entity_id) {
                return None;
            }
        }
        Some(viewer)
    }

    fn lock_current_viewer(&self, viewer: &Arc<TrackingViewer>) -> Option<impl Sized + '_> {
        let seen_by = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        (!self.retired.load(Relaxed)
            && !self.entity.get_entity().is_removed()
            && seen_by
                .get(&viewer.player.gameprofile.id)
                .is_some_and(|current| Arc::ptr_eq(current, viewer)))
        .then_some(seen_by)
    }

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, packet: &P, world: &World) {
        // A pairing created during serialization must not receive this update.
        let last_pairing = {
            let viewers = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
            if !viewers.values().any(|v| v.player.client.java().is_some()) {
                return;
            }
            viewers.last_pairing
        };
        let Some(data) = World::encode_java_update(packet) else {
            return;
        };
        let actor = self.entity.get_player();
        let observed = world.observes_packets();
        let viewers = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        if viewers.last_pairing != last_pairing {
            let clients = viewers
                .values()
                .filter(|v| v.pairing <= last_pairing)
                .filter_map(|v| v.player.client.java());
            return World::send_java_update(&data, clients, observed, |_| false);
        }
        let clients = viewers.values().filter_map(|v| v.player.client.java());
        World::send_java_update(&data, clients, observed, |data| {
            if let Some(actor) = actor
                && let Some(individual) = viewers.shared.send(
                    &actor.client,
                    &viewers.players,
                    std::iter::empty(),
                    data,
                    None,
                    movement::DEFER_AT,
                )
            {
                // A pending position correction only blocks movement deltas.
                for id in individual {
                    if let Some(java) = viewers.get(&id).and_then(|v| v.player.client.java()) {
                        java.try_enqueue_packet(data.clone());
                    }
                }
                return true;
            }
            let Some(others) = viewers
                .direct()
                .and_then(|group| group.send(data, None, usize::MAX, |_| true))
            else {
                return false;
            };
            for viewer in others {
                if let Some(java) = viewer.player.client.java() {
                    java.try_enqueue_packet(data.clone());
                }
            }
            true
        });
    }

    pub fn send_to_tracking_players_bedrock<P: BClientPacket + Sync>(
        &self,
        packet: &P,
        _world: &World,
    ) {
        self.send_bedrock_if(packet, &self.bedrock_viewers(), |_| true);
    }

    fn bedrock_viewers(&self) -> Vec<Arc<TrackingViewer>> {
        if !self.has_bedrock_watchers() {
            return Vec::new();
        }
        self.seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|v| v.player.client.bedrock().is_some())
            .cloned()
            .collect()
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
        client.serialize_broadcast(packet).is_some_and(|bytes| {
            let lock_current = || Some((lock_update()?, self.lock_current_viewer(viewer)?));
            if crate::net::bedrock::BedrockClient::defer_broadcast::<P>() {
                let Some(_guard) = lock_current() else {
                    return false;
                };
                return client.try_enqueue_packet_on_writer(bytes);
            }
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
        self.send_bedrock_if(signal, &self.bedrock_viewers(), |viewer| {
            nearby(&viewer.player)
        })
    }

    fn send_bedrock_if<P: BClientPacket + Sync>(
        &self,
        packet: &P,
        viewers: &[Arc<TrackingViewer>],
        include: impl Fn(&TrackingViewer) -> bool,
    ) -> bool {
        let warden = self.entity.get_entity().entity_type == &EntityType::WARDEN;
        let mut any = false;
        for viewer in viewers {
            if (!warden || viewer.bedrock_spawn_queued.load(Ordering::Acquire)) && include(viewer) {
                any |= self.send_bedrock_viewer(viewer, packet, || Some(()));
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
        let bedrock = self.bedrock_viewers();
        self.send_to_tracking_players(je_packet, world);
        self.send_bedrock_if(be_packet, &bedrock, |_| true);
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

    // The filter itself may change a pairing.
    fn filtered_viewers(&self, filter: impl Fn(&Player) -> bool) -> Vec<Arc<TrackingViewer>> {
        let mut viewers: Vec<_> = self
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        viewers.retain(|viewer| filter(&viewer.player));
        viewers
    }

    fn send_filtered_java(&self, packet: &impl ClientPacket, viewers: &[Arc<TrackingViewer>]) {
        if !viewers.iter().any(|v| v.player.client.java().is_some()) {
            return;
        }
        let Some(data) = World::encode_java_update(packet) else {
            return;
        };
        let current = self.seen_by.read().unwrap_or_else(PoisonError::into_inner);
        for viewer in viewers {
            if current
                .get(&viewer.player.gameprofile.id)
                .is_some_and(|entry| Arc::ptr_eq(entry, viewer))
                && let Some(client) = viewer.player.client.java()
            {
                client.try_enqueue_packet(data.clone());
            }
        }
    }

    pub fn send_to_tracking_players_filtered<P: ClientPacket + Sync, F: Fn(&Player) -> bool>(
        &self,
        packet: &P,
        _world: &World,
        filter: F,
    ) {
        self.send_filtered_java(packet, &self.filtered_viewers(filter));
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
        let viewers = self.filtered_viewers(filter);
        self.send_filtered_java(je_packet, &viewers);
        for viewer in &viewers {
            self.send_bedrock_viewer(viewer, be_packet, || Some(()));
        }
    }
}

/// A set of players or entities waiting for a visibility update.
///
/// The world combines batches that need any of the same regions before
/// comparing player positions with the entities they might see.
#[derive(Default)]
pub(in crate::world) struct TrackingBatch {
    pub(in crate::world) partial: bool,
    pub(in crate::world) players: Vec<Arc<Player>>,
    pub(in crate::world) entities: Vec<Arc<TrackedEntity>>,
}

impl TrackingBatch {
    pub(in crate::world) fn routes(&self, world: &World) -> Option<Vec<RegionRoute>> {
        Self::routes_for(world, &self.players, &self.entities)
    }

    pub(in crate::world) fn current_player(world: &World, player: &Arc<Player>) -> bool {
        std::ptr::eq(player.world().as_ref(), world)
            && world
                .get_player_by_id(player.entity_id())
                .is_some_and(|p| Arc::ptr_eq(&p, player))
    }

    // The independent plan predates entity movement. A stationary player in
    // another batch can see the arrival without having seen the departure.
    fn destination_viewers(world: &World, entities: &[Arc<TrackedEntity>]) -> Vec<Arc<Player>> {
        // A player can cross a viewer's distance limit inside one chunk.
        let destinations: FxHashSet<_> = entities
            .iter()
            .filter_map(|tracked| {
                if tracked.pos_dirty.load(Relaxed) {
                    Some(tracked.entity.get_entity().chunk_pos.load())
                } else {
                    tracked.entered_chunk()
                }
            })
            .collect();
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

    fn viewer_ids(world: &World, entities: &[Arc<TrackedEntity>]) -> FxHashSet<i32> {
        let mut ids = FxHashSet::default();
        Self::for_each_viewer(world, entities, |player| {
            ids.insert(player.entity_id());
        });
        ids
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
            let (min, max) = player.watched_section.load().chunk_bounds();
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
        }
        for id in Self::viewer_ids(world, entities) {
            routes.insert(directory.published_region_for_member(RegionMember::Player(id))?);
        }
        Some(routes.into_iter().collect())
    }

    pub(in crate::world) fn apply_all(
        world: &World,
        players: &[Arc<Player>],
        active: &TickingChunks,
    ) {
        // Tracking flushes coalesced movement after velocity updates.
        let _batch = world.packet_batch(
            players
                .iter()
                .filter(|player| Self::current_player(world, player))
                .map(AsRef::as_ref),
        );
        for player in players {
            if Self::current_player(world, player) {
                player.send_velocity_changes();
            }
        }
        world.entity_tracker.update_all_except(world, active);
    }

    pub(in crate::world) fn apply(world: &World, batches: Vec<Self>) {
        if let [batch] = batches.as_slice() {
            Self::apply_in_region(world, &batch.players, &batch.entities, batch.partial);
            return;
        }
        let mut players = Vec::new();
        let mut entities = Vec::new();
        let partial = batches.iter().any(|batch| batch.partial);
        for batch in batches {
            players.extend(batch.players);
            entities.extend(batch.entities);
        }
        Self::apply_in_region(world, &players, &entities, partial);
    }

    /// Updates visibility while the caller holds the regions returned by [`Self::routes_for`].
    pub(in crate::world) fn apply_in_region(
        world: &World,
        players: &[Arc<Player>],
        entities: &[Arc<TrackedEntity>],
        partial: bool,
    ) {
        // A fallback may own all of this world after a player has moved to
        // another one. Its velocity and tracker now belong to the destination.
        let _batch = world.packet_batch(
            players
                .iter()
                .filter(|player| Self::current_player(world, player))
                .map(AsRef::as_ref),
        );
        let mut viewers = Vec::with_capacity(players.len());
        let roster = coverage::roster(world, entities);
        for player in players {
            if Self::current_player(world, player) {
                player.send_velocity_changes();
                viewers.push(player.clone());
            }
        }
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
            Self::for_each_viewer(world, entities, |viewer| {
                let id = viewer.gameprofile.id;
                if !seen.contains(&id) && Self::current_player(world, viewer) {
                    seen.insert(id);
                    viewers.push(viewer.clone());
                }
            });
        }
        EntityTracker::update_tracked(world, entities, &viewers, &roster, partial);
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

/// Entities present when the delivery job chose which regions to reserve.
pub(crate) struct ChunkPairings(Vec<(Vector2<i32>, Arc<TrackedEntity>)>);

impl ChunkPairings {
    pub(crate) fn apply(
        self,
        player: &Arc<Player>,
        world: &World,
        ready: impl Fn(&Vector2<i32>) -> bool,
    ) {
        for (chunk, tracked) in self.0 {
            if ready(&chunk)
                && !tracked.retired.load(Relaxed)
                && tracked.entity.get_entity().chunk_pos.load() == chunk
            {
                tracked.update_player(player, world);
            }
        }
    }
}

/// Maintains a world's tracked entities and their pairings with players.
///
/// The tracker rebuilds its regional lists when entities enter or leave
/// the world or change regions. If only the viewers change, it can reuse
/// the same lists.
pub struct EntityTracker {
    cache: Mutex<TrackingCache>,
    entity_map: DashMap<i32, Arc<TrackedEntity>>,
}

#[derive(Default)]
struct TrackingCache {
    members: Option<Arc<[Arc<TrackedEntity>]>>,
    groups: Option<Arc<TrackingGroups>>,
}

impl Default for EntityTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityTracker {
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: Mutex::default(),
            entity_map: DashMap::new(),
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

    // Only membership is cached. Pairing still checks current positions.
    fn members(&self) -> Arc<[Arc<TrackedEntity>]> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache
            .members
            .get_or_insert_with(|| {
                self.entity_map
                    .iter()
                    .map(|entry| entry.value().clone())
                    .collect()
            })
            .clone()
    }

    fn tracking_snapshot(
        &self,
        filter: impl Fn(&TrackedEntity) -> bool,
    ) -> Vec<Arc<TrackedEntity>> {
        // Select all recipients before the first callback can change any pairings.
        self.members()
            .iter()
            .filter(|entry| filter(entry))
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn is_tracked_by_any_player(&self, entity_id: i32) -> bool {
        self.get_tracked_entity(entity_id)
            .is_some_and(|t| t.has_viewers())
    }

    pub fn for_each_entity_tracked_by<F: FnMut(&Arc<dyn EntityBase>)>(
        &self,
        player: &Player,
        mut f: F,
    ) {
        for entry in self.members().iter() {
            if entry.is_seen_by(&player.gameprofile.id) {
                f(&entry.entity);
            }
        }
    }

    pub fn add_entity(&self, entity: &Arc<dyn EntityBase>, world: &World) {
        if let Some(tracked) = self.register_entity(entity) {
            self.pair_entity_viewers(&tracked, entity, world);
        }
    }

    /// Registers a tracker without sending spawn packets. Call [`Self::pair_entity_viewers`]
    /// after the entity and its chunk or raid are ready.
    pub fn register_entity(&self, entity: &Arc<dyn EntityBase>) -> Option<Arc<TrackedEntity>> {
        let entity_type = entity.get_entity().entity_type;
        let range = entity_type.client_tracking_range;
        if range == 0 {
            return None;
        }
        let update_interval = entity_type.update_interval;
        let track_deltas = entity_type.track_deltas;
        let entity_id = entity.get_entity().entity_id;

        let mut tracked = TrackedEntity::new(entity.clone(), range, update_interval, track_deltas);
        tracked
            .seen_by
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .pairing_deferred = true;
        let tracked = Arc::new(tracked);
        self.entity_map.insert(entity_id, tracked.clone());
        self.invalidate_members();
        Some(tracked)
    }

    pub(in crate::world) fn cancel_registration(&self, tracked: &Arc<TrackedEntity>) {
        if self
            .entity_map
            .remove_if(&tracked.entity_id, |_, current| {
                Arc::ptr_eq(current, tracked)
            })
            .is_some()
        {
            self.invalidate_members();
        }
    }

    pub fn pair_entity_viewers(
        &self,
        tracked: &Arc<TrackedEntity>,
        entity: &Arc<dyn EntityBase>,
        world: &World,
    ) {
        if tracked.instance_id == entity.get_entity().instance_id {
            self.pair_registered(tracked, world);
        }
    }

    pub(in crate::world) fn pair_registered(
        &self,
        tracked: &Arc<TrackedEntity>,
        world: &World,
    ) -> bool {
        let current = || {
            let base = tracked.entity.get_entity();
            !base.is_removed()
                && std::ptr::eq(base.world.load().as_ref(), world)
                && self
                    .get_tracked_entity(tracked.entity_id)
                    .is_some_and(|entry| Arc::ptr_eq(&entry, tracked))
        };
        if !current() {
            return false;
        }
        tracked
            .seen_by
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .pairing_deferred = false;
        let chunk = tracked.entity.get_entity().chunk_pos.load();
        world.for_each_chunk_watcher(chunk, |player| {
            tracked.update_player(player, world);
        });
        current()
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
            self.invalidate_members();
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

    pub(in crate::world) fn has_tracked_in_chunk(&self, position: Vector2<i32>) -> bool {
        self.members()
            .iter()
            .any(|tracked| tracked.entity.get_entity().chunk_pos.load() == position)
    }

    /// Pairs entities in chunks whose packet was just queued for `player`.
    pub fn update_player_chunks(
        &self,
        player: &Arc<Player>,
        world: &World,
        chunks: &[Vector2<i32>],
    ) {
        self.chunk_pairings(player, world, chunks)
            .apply(player, world, |_| true);
    }

    pub(in crate::world) fn chunk_pairings(
        &self,
        player: &Player,
        world: &World,
        chunks: &[Vector2<i32>],
    ) -> ChunkPairings {
        let Some(first) = chunks.first() else {
            return ChunkPairings(Vec::new());
        };
        let chunk_set: FxHashSet<_> = chunks.iter().copied().collect();
        let viewer = player.entity_id();
        let mut pairings = Vec::new();
        let mut select = |entity: &Entity| {
            let chunk = entity.chunk_pos.load();
            if entity.entity_id != viewer
                && chunk_set.contains(&chunk)
                && let Some(tracked) = self.get_tracked_entity(entity.entity_id)
                && tracked.instance_id == entity.instance_id
            {
                pairings.push((chunk, tracked));
            }
        };
        for entity in world
            .entity_index
            .query_in_chunks(&world.entities, &chunk_set)
        {
            select(entity.get_entity());
        }

        let (mut min, mut max) = (*first, *first);
        for pos in chunks {
            min.x = min.x.min(pos.x);
            min.y = min.y.min(pos.y);
            max.x = max.x.max(pos.x);
            max.y = max.y.max(pos.y);
        }
        world.entity_index.for_each_player_in_xz(
            &world.players.load_full(),
            f64::from(min.x) * 16.0 - 16.0,
            (f64::from(max.x) + 1.0) * 16.0 + 16.0,
            f64::from(min.y) * 16.0 - 16.0,
            (f64::from(max.y) + 1.0) * 16.0 + 16.0,
            |other| select(other.get_entity()),
        );
        ChunkPairings(pairings)
    }

    /// Pairs local entities and returns chunks that still need a delivery job.
    pub(crate) fn pair_chunk_entities(
        &self,
        player: &Arc<Player>,
        world: &World,
        chunks: &[Vector2<i32>],
        player_turn: Option<&RegionContext>,
    ) -> Vec<Vector2<i32>> {
        let selected = self.chunk_pairings(player, world, chunks);
        let mut deferred = FxHashSet::default();
        let directory = world.regions();
        if !selected.0.is_empty()
            && let Some(context) = player_turn
            && (!directory.covers_chunks(context.route(), chunks.iter().copied())
                || (directory.needs_maintenance() && !directory.is_only_region(context.route())))
        {
            // Transfers elsewhere in the world need not delay local pairings.
            let held = |route| context.contains_route(route);
            let owns_player = directory
                .published_region_for_member(player.get_entity().region_member())
                .is_some_and(held);
            for (chunk, tracked) in &selected.0 {
                let member = tracked.entity.get_entity().region_member();
                if !owns_player
                    || !directory.region_at(*chunk).is_some_and(held)
                    || !directory
                        .published_region_for_member(member)
                        .is_some_and(held)
                {
                    deferred.insert(*chunk);
                }
            }
        }
        selected.apply(player, world, |chunk| !deferred.contains(chunk));
        if deferred.is_empty() {
            Vec::new()
        } else {
            chunks
                .iter()
                .copied()
                .filter(|pos| deferred.remove(pos))
                .collect()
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

        let instance = entity.get_entity().instance_id;
        if let Some((_, tracked)) = self
            .entity_map
            .remove_if(&entity_id, |_, tracked| tracked.instance_id == instance)
        {
            self.invalidate_members();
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
        if let Some(tracked) = self.get_tracked_entity(entity.get_entity().entity_id)
            && tracked.instance_id == entity.get_entity().instance_id
        {
            let new_pos = chunk_section_from_pos(&entity.get_entity().block_pos.load());
            tracked.last_section_pos.store(new_pos);
            let entity_chunk = Vector2::new(new_pos.x, new_pos.z);
            let mut seen_ids = FxHashSet::default();
            let existing: Vec<Arc<Player>> = {
                let seen_by = tracked
                    .seen_by
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                seen_by
                    .values()
                    .map(|viewer| viewer.player.clone())
                    .collect()
            };
            for player in &existing {
                seen_ids.insert(player.gameprofile.id);
                tracked.update_player(player, world);
            }
            world.for_each_chunk_watcher(entity_chunk, |player| {
                if !seen_ids.contains(&player.gameprofile.id) {
                    tracked.update_player(player, world);
                }
            });
        }
    }

    fn invalidate_members(&self) {
        let old = std::mem::take(&mut *self.cache.lock().unwrap_or_else(PoisonError::into_inner));
        drop(old);
    }

    /// Returns `None` if an entity has no published region or the region map
    /// changes while the tracker is building the lists.
    pub(in crate::world) fn tracking_groups(
        &self,
        world: &World,
        active: &TickingChunks,
    ) -> Option<Arc<TrackingGroups>> {
        let directory = world.regions();
        let revision = directory.revision();
        // After a merge, a tick can still cover only part of the new region.
        if active.deferred.is_none()
            && let Some(groups) = &self
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .groups
            && groups.revision == revision
        {
            return Some(groups.clone());
        }
        let members = self.members();
        let mut groups = FxHashMap::default();
        for entry in members.iter() {
            let base = entry.entity.get_entity();
            if !active.includes(base.chunk_pos.load()) {
                continue;
            }
            let route = directory.published_region_for_member(base.region_member())?;
            groups
                .entry(route)
                .or_insert_with(Vec::new)
                .push(entry.clone());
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
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if !cache
            .members
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &members))
        {
            return None;
        }
        if active.deferred.is_none() {
            cache.groups = Some(groups.clone());
        }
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
        active: &TickingChunks,
        players: &[Arc<Player>],
    ) -> Result<Option<Vec<TrackingBatch>>, SchedulerError> {
        let Some(groups) = self.tracking_groups(world, active) else {
            return Ok(None);
        };
        let watched: FxHashSet<_> = players
            .iter()
            .flat_map(|player| {
                let (min, max) = player.watched_section.load().chunk_bounds();
                world.regions().routes_in_area(min, max)
            })
            .collect();
        let pending: Vec<_> = groups
            .regions
            .par_iter()
            .map(|region| {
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
                partial: active.deferred.is_some(),
                players: Vec::new(),
                entities: region.entities.clone(),
            });
        }
        batches.extend(players.iter().map(|player| TrackingBatch {
            partial: active.deferred.is_some(),
            players: vec![player.clone()],
            entities: Vec::new(),
        }));
        Ok(Some(batches))
    }

    pub fn update_all(&self, world: &World) {
        self.update_all_except(world, &TickingChunks::default());
    }

    pub(in crate::world) fn update_all_except(&self, world: &World, active: &TickingChunks) {
        let members = self.members();
        let selected;
        let entities = if active.deferred.is_none() {
            members.as_ref()
        } else {
            selected = members
                .iter()
                .filter(|tracked| active.includes(tracked.entity.get_entity().chunk_pos.load()))
                .cloned()
                .collect::<Vec<_>>();
            &selected
        };
        let roster = world.players.load();
        Self::update_tracked(world, entities, &roster, &roster, active.deferred.is_some());
    }

    fn update_tracked(
        world: &World,
        tracked_entities: &[Arc<TrackedEntity>],
        players: &[Arc<Player>],
        roster: &Arc<PlayerRegistry>,
        partial: bool,
    ) {
        let regional = RegionContext::current().is_some();
        // A new pairing or a recovered viewer gets the position after this tick's moves.
        for tracked in tracked_entities {
            if tracked.entity.get_player().is_some() {
                tracked.send_pending_player_move(world);
                tracked.flush_player_moves(world);
            }
        }
        let all_snapshots: Vec<_> = players.iter().map(PlayerViewSnapshot::new).collect();
        let bounds = coverage::ViewBounds::new(roster, &all_snapshots);
        let slots = visibility::ViewerSlots::new(world);
        let all = visibility::PlayerViews::new(&slots, &all_snapshots, bounds.as_ref());

        let mut entity_moved = vec![false; tracked_entities.len()];
        let update_position = |(tracked, moved_slot): (&Arc<TrackedEntity>, &mut bool)| {
            let new_pos = chunk_section_from_pos(&tracked.entity.get_entity().block_pos.load());
            let old_pos = tracked.last_section_pos.load();
            let section_changed = old_pos != new_pos;
            let sub_section_moved = tracked.pos_dirty.swap(false, Relaxed);
            if section_changed || sub_section_moved {
                *moved_slot = true;
                let chunk_changed = old_pos.x != new_pos.x || old_pos.z != new_pos.z;
                all.update(tracked, chunk_changed);
                if section_changed {
                    tracked.last_section_pos.store(new_pos);
                }
            } else if !tracked.refresh_view.load(Relaxed) {
                return None;
            }
            // A partial tick can miss a viewer's move. Keep checking until a full pass sees it.
            tracked.entity.get_player().map(|_| {
                tracked.refresh_view.store(partial, Relaxed);
                tracked.entity_id
            })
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
            let moved_views =
                visibility::PlayerViews::new(&slots, &moved_snapshots, bounds.as_ref());
            let update_player = |(tracked, &moved): (&Arc<TrackedEntity>, &bool)| {
                if !moved {
                    moved_views.update(tracked, false);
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
            tracked.flush_missing_pairing_snapshots();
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

    async fn cancel_tracked_packet(
        packet_id: i32,
        send: impl FnOnce(&TrackedEntity, &World),
    ) -> Result<Vec<i32>, Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::read_java_packets_through_marker;

        struct CancelPacket(i32, AtomicU32);

        impl EventRwHandler<PacketSentEvent> for CancelPacket {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == self.0 {
                        self.1.fetch_add(1, Relaxed);
                        event.cancelled = true;
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
        let (viewer, peer) = java_sound_recipient(&server, &world, "Viewer")?;
        let tracked = TrackedEntity::new(actor, 64, 2, false);
        tracked.insert_viewer(&viewer).ok_or("Missing viewer")?;
        let observer = Arc::new(CancelPacket(packet_id, AtomicU32::new(0)));
        server
            .plugin_manager
            .register_blocking(observer.clone(), EventPriority::Normal, None);

        send(&tracked, &world);
        let client = viewer.client.java().ok_or("Expected a Java viewer")?;
        assert!(client.try_send_packet(&CKeepAlive::new(71)));
        let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
        let packets = read_java_packets_through_marker(&mut reader, CURRENT_MC_VERSION, 71).await?;
        assert_eq!(observer.1.load(Relaxed), 1);
        server.shutdown().await;
        Ok(packets.into_iter().map(|packet| packet.id).collect())
    }

    #[tokio::test]
    async fn cancelling_body_rotation_still_sends_the_head_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        let body_id = CUpdateEntityRot::to_id(CURRENT_MC_VERSION);
        let sent = cancel_tracked_packet(body_id, |tracked, world| {
            let id = VarInt(tracked.entity_id);
            let body = CUpdateEntityRot::new(id, 64, 0, true);
            tracked.send_player_move(world, &body, Some(&CHeadRot::new(id, 64)));
        })
        .await?;
        assert_eq!(sent, [CHeadRot::to_id(CURRENT_MC_VERSION)]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bedrock_motion_observer_can_replace_the_pairing_without_receiving_stale_motion()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::net::{
            GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
        };

        use pumpkin_protocol::bedrock::client::CMovePlayer;
        struct Replace(Arc<TrackedEntity>, Vec<Bytes>);
        impl EventRwHandler<PacketSentEvent> for Replace {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CSetActorMotion::PACKET_ID {
                        assert!(self.0.seen_by.try_write().is_ok());
                        self.0.forget_player(&event.player);
                        assert!(self.0.insert_viewer(&event.player).is_some());
                        event
                            .extra_packets
                            .push((event.packet_id, event.payload.clone()));
                        for packet in &self.1 {
                            let mut payload = packet.as_ref();
                            let id = VarUInt::read(&mut payload).unwrap();
                            event
                                .extra_packets
                                .push((id.0 as i32, Bytes::copy_from_slice(payload)));
                        }
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (actor, _peer) = java_sound_recipient(&server, &world, "Moving")?;
        let tracked = Arc::new(TrackedEntity::new(actor.clone(), 64, 2, false));
        let client = test_client(&server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: Uuid::new_v4(),
                name: "Observer".to_owned(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            pumpkin_util::GameMode::Survival,
        ));
        client.set_player(player.clone());
        let before = tracked.insert_viewer(&player).ok_or("Missing viewer")?;
        let mut changed = actor.bedrock_move_packet(CMovePlayer::MODE_NORMAL, true, 0);
        changed.yaw = 47.;
        let stale = client.serialize_packet(&changed)?;
        changed.player_runtime_id = VarULong(player.entity_id() as u64);
        let other = client.serialize_packet(&changed)?;
        server.plugin_manager.register_blocking(
            Arc::new(Replace(tracked.clone(), vec![stale, other.clone()])),
            EventPriority::Normal,
            None,
        );
        let entity = tracked.entity.get_entity();
        entity.velocity.store(Vector3::new(0.5, 0.0, 0.0));
        tracked.send_motion(entity, &world, None);
        assert!(before.forgotten.load(Relaxed));
        assert!(tracked.is_seen_by(&player.gameprofile.id));
        assert_eq!(test_packets(&client).await, [other]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_packet_observer_can_cancel_tracked_velocity()
    -> Result<(), Box<dyn std::error::Error>> {
        let velocity_id = CEntityVelocity::to_id(CURRENT_MC_VERSION);
        let sent = cancel_tracked_packet(velocity_id, |tracked, world| {
            let entity = tracked.entity.get_entity();
            entity.velocity.store(Vector3::new(0.5, 0.0, 0.0));
            tracked.send_motion(entity, world, None);
        })
        .await?;
        assert!(sent.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn shared_viewer_is_resolved_once_per_pass_and_follows_its_new_region()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, passive::cow::CowEntity};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Viewer")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        let mut batch = TrackingBatch::default();
        for x in [4., 6.] {
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(x, 64., 8.),
                &EntityType::COW,
            ));
            assert!(world.add_entity_silent(cow.clone()));
            let tracked = world
                .entity_tracker
                .get_tracked_entity(cow.get_entity().entity_id)
                .ok_or("Missing cow tracker")?;
            tracked.insert_viewer(&player).ok_or("Missing viewer")?;
            batch.entities.push(tracked);
        }
        world.maintain_regions().await?;
        assert_eq!(TrackingBatch::viewer_ids(&world, &batch.entities).len(), 1);
        assert_eq!(batch.routes(&world).ok_or("Missing region")?.len(), 1);

        player.get_entity().set_pos(Vector3::new(4104., 64., 8.));
        world.maintain_regions().await?;
        assert_eq!(batch.routes(&world).ok_or("Missing regions")?.len(), 2);
        server.shutdown().await;
        Ok(())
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
            partial: false,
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
            partial: false,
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
            .update_regions(&world, &TickingChunks::default(), &[])?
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
                .update_regions(&world, &TickingChunks::default(), &[])?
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
            replacement_role: role(&[2]),
        };
        let id = pumpkin_protocol::bedrock::client::CSetActorLink::PACKET_ID as u8;
        assert!(update.overlaps(3, &[id, 6, 4, 2]));
        assert!(!update.overlaps(3, &[id, 6, 4, 1]));
        assert!(!update.overlaps(3, &[id, 6, 4, 0]));
        assert!(!update.overlaps(3, &[id, 6, 2, 1]));
    }

    #[tokio::test]
    async fn single_moved_viewer_leaving_watched_chunks_is_unpaired()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (target, _peer) = java_sound_recipient(&server, &world, "Target")?;
        let tracked = TrackedEntity::new(target, 64, 1, true);
        let (player, _viewer_peer) = java_sound_recipient(&server, &world, "Viewer")?;
        tracked.insert_viewer(&player).ok_or("Missing viewer")?;
        let mut watched = player.watched_section.load();
        watched.center = Vector2::new(1024, 1024);
        let snapshot = PlayerViewSnapshot {
            player: &player,
            entity_id: player.get_entity().entity_id,
            pos: player.get_entity().pos.load(),
            watched,
            view_distance: 8,
        };
        let slots = visibility::ViewerSlots::new(&world);
        visibility::PlayerViews::new(&slots, &[snapshot], None).update(&tracked, false);
        assert!(!tracked.has_viewers());
        Ok(())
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
