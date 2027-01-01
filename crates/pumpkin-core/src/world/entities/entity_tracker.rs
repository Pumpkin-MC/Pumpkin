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

use bytes::{BufMut, Bytes};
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
    CUpdateEntityPosRot, CUpdateEntityRot, Metadata, MinecartStep,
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
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::decoration::item_frame::ItemFrameEntity;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::net::ClientPlatform;
use crate::net::java::JavaClient;
use crate::world::World;
use crate::world::chunker::get_view_distance;

/// Vanilla `ServerEntity.sendChanges`: framed maps are synced every 10 tracker ticks.
const ITEM_FRAME_MAP_UPDATE_INTERVAL: u32 = 10;

/// Vanilla `VecDeltaCodec.encode`: Java `Math.round` on the 1/4096
fn encode_pos(value: f64) -> i64 {
    (value * 4096.0 + 0.5).floor() as i64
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PositionSync {
    Current,
    Deferred,
    AwaitingWriter,
    Cancelled,
}

/// Identifies one pairing. A player can start tracking the same entity again
/// while packets from an earlier pairing are still waiting to be sent.
struct TrackingViewer {
    position_sync: AtomicCell<PositionSync>,
    position_result: AtomicCell<Option<tokio::sync::oneshot::Receiver<bool>>>,
    /// Player movement sequence captured when this viewer's spawn packet was queued.
    /// `u64::MAX` until `send_pairing` finishes queueing the spawn packet.
    spawn_move_seq: AtomicU64,
    bedrock_spawn_queued: AtomicBool,
    forgotten: AtomicBool,
    missing_equipment_snapshot: AtomicBool,
    missing_effects_snapshot: AtomicBool,
    player: Arc<Player>,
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
    /// Serializes player `last_sent_*` / `move_seq` updates against async `send_pairing`
    /// spawn snapshot reads so a newly paired viewer never double-applies or drops a delta.
    player_move_lock: Mutex<()>,
    move_seq: AtomicU64,
    player_move_dirty: AtomicBool,
    deferred_player_moves: AtomicBool,
    missing_pairing_snapshots: AtomicBool,
    retired: AtomicBool,
    /// Bedrock players in `seen_by`.
    bedrock_watchers: AtomicU32,
    pub last_section_pos: AtomicCell<Vector3<i32>>,
    pos_dirty: AtomicBool,
    tick_count: AtomicU32,
    teleport_delay: AtomicU32,
    was_on_ground: AtomicBool,
    was_riding: AtomicBool,
    bedrock_pos: AtomicCell<Vector3<f64>>,
    /// Packed pitch, yaw, head yaw.
    bedrock_rot: AtomicCell<[u8; 3]>,
}

type PendingBedrockMove = (
    Arc<TrackedEntity>,
    pumpkin_protocol::bedrock::client::CMovePlayer,
);
type PlayerMoveShard = (Vec<Vec<Bytes>>, Vec<PendingBedrockMove>);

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
            entity,
            entity_id,
            tracking_range: range,
            update_interval,
            track_deltas,
            seen_by: RwLock::default(),
            player_move_lock: Mutex::new(()),
            move_seq: AtomicU64::new(0),
            player_move_dirty: AtomicBool::new(false),
            deferred_player_moves: AtomicBool::new(false),
            missing_pairing_snapshots: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            bedrock_watchers: AtomicU32::new(0),
            last_section_pos: AtomicCell::new(last_section_pos),
            pos_dirty: AtomicBool::new(false),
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

    /// Coalesces all client movement packets received during a tick into one tracker
    /// broadcast per player, matching vanilla `ServerEntity.sendChanges` cadence.
    /// Computes and encodes any pending relative player move for batched per-viewer dispatch.
    /// Absolute teleports are dispatched immediately; returns encoded Java movement bytes and
    /// any pending Bedrock move packet so callers enqueue Java packets before invoking
    /// synchronous Bedrock observers.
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
            world.send_to_tracking_players_editioned(
                entity,
                &CEntityPositionSync::new(
                    entity_id.into(),
                    pos,
                    Vector3::new(0.0, 0.0, 0.0),
                    entity.yaw.load(),
                    entity.pitch.load(),
                    entity.head_yaw.load(),
                    on_ground,
                ),
                &player.bedrock_move_packet(
                    pumpkin_protocol::bedrock::client::CMovePlayer::MODE_TELEPORT,
                    on_ground,
                    0,
                ),
            );
            world.send_to_tracking_players_bedrock(
                entity,
                &player.bedrock_move_packet(
                    pumpkin_protocol::bedrock::client::CMovePlayer::MODE_NORMAL,
                    on_ground,
                    0,
                ),
            );
            if rot_changed || head_changed {
                world.send_to_tracking_players(entity, &CHeadRot::new(entity_id.into(), head));
            }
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

    fn send_encoded_player_move(
        &self,
        world: &World,
        move_seq: Option<u64>,
        first: &Bytes,
        second: Option<&Bytes>,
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
        for viewer in viewers.values() {
            if let Some(seq) = move_seq
                && viewer.spawn_move_seq.load(Ordering::Acquire) >= seq
            {
                continue;
            }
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
            if !observed && client.version.load() == CURRENT_MC_VERSION {
                client.try_enqueue_unobserved_pair(first.clone(), second.cloned());
            } else {
                client.try_enqueue_packet(first.clone());
                if let Some(second) = second {
                    client.try_enqueue_packet(second.clone());
                }
            }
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
        let delta = match (
            i16::try_from(encode_pos(pos.x) - encode_pos(base.x)),
            i16::try_from(encode_pos(pos.y) - encode_pos(base.y)),
            i16::try_from(encode_pos(pos.z) - encode_pos(base.z)),
        ) {
            (Ok(x), Ok(y), Ok(z)) => Some(Vector3::new(x, y, z)),
            _ => None,
        };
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
            None,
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
        already_seen: Option<bool>,
    ) {
        let dx = player_pos.x - entity_pos.x;
        let dz = player_pos.z - entity_pos.z;
        let dist_sq = dx.mul_add(dx, dz * dz);

        let visible_range_blocks = f64::from((effective_range as i32).min(player_vd) * 16);
        let range_sq = visible_range_blocks * visible_range_blocks;

        if dist_sq <= range_sq && self.broadcast_to_player(player) {
            if !chunk_changed
                && already_seen.unwrap_or_else(|| {
                    self.seen_by
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains_key(&player.gameprofile.id)
                })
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
        if already_seen != Some(false) {
            self.remove_player(player);
        }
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
                None,
            );
        }
    }

    fn update_snapshot_viewer(
        &self,
        snap: &PlayerViewSnapshot<'_>,
        entity_chunk: Vector2<i32>,
        chunk_changed: bool,
        already_seen: Option<bool>,
        lazy_state: &mut Option<(Vector3<f64>, u32)>,
    ) {
        if snap.entity_id == self.entity_id {
            return;
        }
        if !snap
            .watched
            .is_within_distance(entity_chunk.x, entity_chunk.y)
        {
            if already_seen.unwrap_or_else(|| self.is_seen_by(&snap.player.gameprofile.id)) {
                self.remove_player(snap.player);
            }
            return;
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
            already_seen,
        );
    }

    #[expect(clippy::too_many_lines)]
    fn update_players_from_index(
        &self,
        snapshots: &[PlayerViewSnapshot<'_>],
        snapshot_by_uuid: &FxHashMap<Uuid, usize>,
        buckets: &FxHashMap<(i32, i32), Vec<usize>>,
        max_vd: i32,
        chunk_changed: bool,
    ) {
        const INLINE_VIEWER_CAP: usize = 16;
        if snapshots.is_empty() {
            return;
        }
        let entity_chunk = self.entity.get_entity().chunk_pos.load();
        let mut lazy_state: Option<(Vector3<f64>, u32)> = None;

        // Small-player fast path: linear scan without per-entity Vec/HashSet allocations.
        if snapshots.len() <= 8 {
            for snapshot in snapshots {
                self.update_snapshot_viewer(
                    snapshot,
                    entity_chunk,
                    chunk_changed,
                    None,
                    &mut lazy_state,
                );
            }
            return;
        }

        // First re-check existing viewers that appear in `snapshots` (no Arc clones, release lock first).
        // Use a stack buffer for the common <= 16 viewer case to avoid per-entity heap allocations.
        let mut inline_buf = [0usize; INLINE_VIEWER_CAP];
        let mut inline_len = 0usize;
        let mut spilled: Vec<usize> = Vec::new();
        {
            let seen_by = self
                .seen_by
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for uuid in seen_by.keys() {
                if let Some(&idx) = snapshot_by_uuid.get(uuid) {
                    if !spilled.is_empty() {
                        spilled.push(idx);
                    } else if inline_len < INLINE_VIEWER_CAP {
                        inline_buf[inline_len] = idx;
                        inline_len += 1;
                    } else {
                        spilled.reserve(seen_by.len());
                        spilled.extend_from_slice(&inline_buf);
                        spilled.push(idx);
                    }
                }
            }
        }

        let checked_set: Option<FxHashSet<usize>> = if spilled.is_empty() {
            for &idx in &inline_buf[..inline_len] {
                self.update_snapshot_viewer(
                    &snapshots[idx],
                    entity_chunk,
                    chunk_changed,
                    Some(true),
                    &mut lazy_state,
                );
            }
            None
        } else {
            let mut set =
                FxHashSet::with_capacity_and_hasher(spilled.len(), rustc_hash::FxBuildHasher);
            for idx in spilled {
                set.insert(idx);
                self.update_snapshot_viewer(
                    &snapshots[idx],
                    entity_chunk,
                    chunk_changed,
                    Some(true),
                    &mut lazy_state,
                );
            }
            Some(set)
        };
        let inline_checked = &inline_buf[..inline_len];

        // Next check nearby players in `snapshots` for new pairings using exact 64-block cells.
        let (entity_pos, effective_range) = *lazy_state.get_or_insert_with(|| {
            (
                self.entity.get_entity().pos.load(),
                self.get_effective_range(),
            )
        });
        let max_dist = f64::from((effective_range as i32).min(max_vd) * 16);
        let min_bx = ((entity_pos.x - max_dist).floor() as i32) >> 6;
        let max_bx = ((entity_pos.x + max_dist).floor() as i32) >> 6;
        let min_bz = ((entity_pos.z - max_dist).floor() as i32) >> 6;
        let max_bz = ((entity_pos.z + max_dist).floor() as i32) >> 6;

        for bx in min_bx..=max_bx {
            for bz in min_bz..=max_bz {
                let Some(indices) = buckets.get(&(bx, bz)) else {
                    continue;
                };
                for &idx in indices {
                    let already_checked = checked_set
                        .as_ref()
                        .map_or_else(|| inline_checked.contains(&idx), |set| set.contains(&idx));
                    if already_checked {
                        continue;
                    }
                    self.update_snapshot_viewer(
                        &snapshots[idx],
                        entity_chunk,
                        chunk_changed,
                        Some(false),
                        &mut lazy_state,
                    );
                }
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
                if self.entity.get_player().is_some() {
                    let _move_guard = self
                        .player_move_lock
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let seq = self.move_seq.load(Ordering::Acquire);
                    self.entity.send_java_spawn_packets(client, &mut enqueue);
                    viewer.spawn_move_seq.store(seq, Ordering::Release);
                } else {
                    self.entity.send_java_spawn_packets(client, &mut enqueue);
                }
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
            match player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    // Acquire the viewer before equipment or effects on both platforms.
                    let Some(_viewer) = lock_if_current() else {
                        return;
                    };
                    if let Ok(gear) = living.entity_equipment.try_lock() {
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
                        if let Ok(gear) = living.entity_equipment.try_lock() {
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
        if id == pumpkin_protocol::bedrock::server::actor_event::SActorEvent::PACKET_ID {
            return self.entity.get_entity().entity_type == &EntityType::WARDEN
                && VarULong::read(&mut payload).is_ok_and(|id| id.0 == self.entity_id as u64);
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
            position_sync: AtomicCell::new(PositionSync::Current),
            position_result: AtomicCell::new(None),
            spawn_move_seq: AtomicU64::new(u64::MAX),
            bedrock_spawn_queued: AtomicBool::new(false),
            forgotten: AtomicBool::new(false),
            missing_equipment_snapshot: AtomicBool::new(false),
            missing_effects_snapshot: AtomicBool::new(false),
            player: player.clone(),
        });
        entry.insert(viewer.clone());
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
    #[cfg(test)]
    pub(crate) fn send_player_move(
        &self,
        world: &World,
        movement: &impl ClientPacket,
        head: Option<&CHeadRot>,
    ) {
        let first = JavaClient::encode_packet(movement).ok();
        let second = head.and_then(|pkt| JavaClient::encode_packet(pkt).ok());
        match (first, second) {
            (Some(first), second) => {
                self.send_encoded_player_move(world, None, &first, second.as_ref());
            }
            (None, Some(first)) => self.send_encoded_player_move(world, None, &first, None),
            (None, None) => {}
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

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, packet: &P, _world: &World) {
        let seen_by = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen_by.is_empty() {
            return;
        }
        World::broadcast_java_players(packet, seen_by.values().map(|viewer| &viewer.player));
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
        if !self.has_bedrock_watchers() {
            return;
        }
        let seen_by = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let recipients = seen_by
            .values()
            .filter_map(|viewer| viewer.player.client.bedrock());
        World::broadcast_bedrock_grouped(packet, recipients);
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
        for viewer in self.bedrock_viewers() {
            if viewer.bedrock_spawn_queued.load(Ordering::Acquire) && include(&viewer) {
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
        // Snapshot recipients and release `seen_by` before packet serialization/dispatch so
        // synchronous `PacketSentEvent` handlers cannot deadlock on `seen_by.write()`.
        let recipients: Vec<Arc<Player>> = {
            let seen_by = self
                .seen_by
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if seen_by.is_empty() {
                return;
            }
            seen_by
                .values()
                .map(|viewer| viewer.player.clone())
                .collect()
        };
        World::broadcast_java_players(je_packet, recipients.iter());
        if self.has_bedrock_watchers() {
            World::broadcast_bedrock_grouped(
                be_packet,
                recipients.iter().filter_map(|p| p.client.bedrock()),
            );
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
        let seen_by = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen_by.is_empty() {
            return;
        }
        World::broadcast_java_players(
            packet,
            seen_by
                .values()
                .map(|viewer| &viewer.player)
                .filter(|p| filter(p)),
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
        let seen_by = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen_by.is_empty() {
            return;
        }
        let recipients = seen_by
            .values()
            .map(|viewer| &viewer.player)
            .filter(|p| filter(p));
        if !self.has_bedrock_watchers() {
            World::broadcast_java_players(je_packet, recipients);
            return;
        }
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();
        for p in recipients {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }
        World::broadcast_java_clients(je_packet, java_recipients.into_iter());
        World::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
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
    entity_map: DashMap<i32, Arc<TrackedEntity>>,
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
            groups: Mutex::default(),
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

    fn tracking_snapshot(
        &self,
        filter: impl Fn(&TrackedEntity) -> bool,
    ) -> Vec<Arc<TrackedEntity>> {
        // Pairing can fire packet observers that add or remove a tracked entity.
        self.entity_map
            .iter()
            .filter(|entry| filter(entry.value()))
            .map(|entry| entry.value().clone())
            .collect()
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
        for entry in &self.entity_map {
            if entry.value().is_seen_by(&player.gameprofile.id) {
                f(&entry.value().entity);
            }
        }
    }

    pub fn register_entity(&self, entity: &Arc<dyn EntityBase>) -> Option<Arc<TrackedEntity>> {
        let entity_type = entity.get_entity().entity_type;
        let range = entity_type.client_tracking_range;
        if range == 0 {
            return None;
        }
        let update_interval = entity_type.update_interval;
        let track_deltas = entity_type.track_deltas;
        let entity_id = entity.get_entity().entity_id;

        let tracked = Arc::new(TrackedEntity::new(
            entity.clone(),
            range,
            update_interval,
            track_deltas,
        ));
        self.entity_map.insert(entity_id, tracked.clone());
        self.invalidate_groups();
        Some(tracked)
    }

    pub fn pair_entity_viewers(
        &self,
        tracked: &Arc<TrackedEntity>,
        entity: &Arc<dyn EntityBase>,
        world: &World,
    ) {
        let entity_chunk = entity.get_entity().chunk_pos.load();
        world.for_each_chunk_watcher(entity_chunk, |player| {
            tracked.update_player(player, world);
        });
    }

    pub fn add_entity(&self, entity: &Arc<dyn EntityBase>, world: &World) {
        if let Some(tracked) = self.register_entity(entity) {
            self.pair_entity_viewers(&tracked, entity, world);
        }
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player_arc: &Arc<Player>, world: &World) {
        let watched = player_arc.watched_section.load();
        if watched.view_distance.get() <= 1 {
            return;
        }
        let entity_id = player_arc.get_entity().entity_id;

        for entity in world
            .entity_index
            .query_in_watched_section(&world.entities, watched)
        {
            let id = entity.get_entity().entity_id;
            if id != entity_id
                && let Some(tracked) = self.get_tracked_entity(id)
            {
                tracked.update_player(player_arc, world);
            }
        }

        let players = world.players.load_full();
        let radius = f64::from(watched.view_distance.get()) + 1.0;
        let center_x = f64::from(watched.center.x);
        let center_z = f64::from(watched.center.y);
        world.entity_index.for_each_player_in_xz(
            &players,
            (center_x - radius) * 16.0 - 16.0,
            (center_x + radius + 1.0) * 16.0 + 16.0,
            (center_z - radius) * 16.0 - 16.0,
            (center_z + radius + 1.0) * 16.0 + 16.0,
            |other| {
                let other_id = other.entity_id();
                if other_id != entity_id {
                    let other_chunk = other.get_entity().chunk_pos.load();
                    if watched.is_within_distance(other_chunk.x, other_chunk.y)
                        && let Some(tracked) = self.get_tracked_entity(other_id)
                    {
                        tracked.update_player(player_arc, world);
                    }
                }
            },
        );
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
        let entity_id = player.get_entity().entity_id;
        match chunks {
            [] => {}
            &[chunk] => {
                for entity in world.entity_index.query_in_chunk(&world.entities, chunk) {
                    let id = entity.get_entity().entity_id;
                    if id != entity_id
                        && let Some(tracked) = self.get_tracked_entity(id)
                    {
                        tracked.update_player(player, world);
                    }
                }

                let players = world.players.load_full();
                world.entity_index.for_each_player_in_xz(
                    &players,
                    f64::from(chunk.x) * 16.0 - 16.0,
                    (f64::from(chunk.x) + 1.0) * 16.0 + 16.0,
                    f64::from(chunk.y) * 16.0 - 16.0,
                    (f64::from(chunk.y) + 1.0) * 16.0 + 16.0,
                    |other| {
                        let other_id = other.entity_id();
                        if other_id != entity_id
                            && other.get_entity().chunk_pos.load() == chunk
                            && let Some(tracked) = self.get_tracked_entity(other_id)
                        {
                            tracked.update_player(player, world);
                        }
                    },
                );
            }
            _ => {
                let chunk_set: FxHashSet<_> = chunks.iter().copied().collect();

                // Non-player entities in those chunks via the chunk-column spatial index.
                let entities = world
                    .entity_index
                    .query_in_chunks(&world.entities, &chunk_set);
                for entity in entities {
                    let id = entity.get_entity().entity_id;
                    if id != entity_id
                        && let Some(tracked) = self.get_tracked_entity(id)
                    {
                        tracked.update_player(player, world);
                    }
                }

                // Players in those chunks via the coarse player spatial index.
                let (mut min_cx, mut max_cx) = (i32::MAX, i32::MIN);
                let (mut min_cz, mut max_cz) = (i32::MAX, i32::MIN);
                for c in chunks {
                    min_cx = min_cx.min(c.x);
                    max_cx = max_cx.max(c.x);
                    min_cz = min_cz.min(c.y);
                    max_cz = max_cz.max(c.y);
                }
                let players = world.players.load_full();
                world.entity_index.for_each_player_in_xz(
                    &players,
                    f64::from(min_cx) * 16.0 - 16.0,
                    (f64::from(max_cx) + 1.0) * 16.0 + 16.0,
                    f64::from(min_cz) * 16.0 - 16.0,
                    (f64::from(max_cz) + 1.0) * 16.0 + 16.0,
                    |other| {
                        let other_id = other.entity_id();
                        if other_id != entity_id
                            && chunk_set.contains(&other.get_entity().chunk_pos.load())
                            && let Some(tracked) = self.get_tracked_entity(other_id)
                        {
                            tracked.update_player(player, world);
                        }
                    },
                );
            }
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

    fn invalidate_groups(&self) {
        *self.groups.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Returns `None` if an entity has no published region or the region map
    /// changes while the tracker is building the lists.
    pub(in crate::world) fn tracking_groups(&self, world: &World) -> Option<Arc<TrackingGroups>> {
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
        Self::update_tracked(
            world,
            &self.tracking_snapshot(|tracked| {
                deferred.is_empty()
                    || !deferred.contains_chunk(tracked.entity.get_entity().chunk_pos.load())
            }),
            &world.players.load(),
        );
    }

    #[expect(clippy::too_many_lines)]
    fn update_tracked(
        world: &World,
        tracked_entities: &[Arc<TrackedEntity>],
        players: &[Arc<Player>],
    ) {
        let regional = RegionContext::current().is_some();

        let build_all_index = players.len() > 8;
        let mut all_snapshots: Vec<PlayerViewSnapshot<'_>> = Vec::with_capacity(players.len());
        let mut snapshot_by_uuid: FxHashMap<Uuid, usize> = if build_all_index {
            FxHashMap::with_capacity_and_hasher(players.len(), rustc_hash::FxBuildHasher)
        } else {
            FxHashMap::default()
        };
        let mut all_buckets: FxHashMap<(i32, i32), Vec<usize>> = FxHashMap::default();
        let mut max_vd: i32 = 0;

        for (idx, player) in players.iter().enumerate() {
            let entity = player.get_entity();
            let pos = entity.pos.load();
            let watched = player.watched_section.load();
            let view_distance = get_view_distance(player).get() as i32;
            max_vd = max_vd.max(view_distance);
            if build_all_index {
                snapshot_by_uuid.insert(player.gameprofile.id, idx);
                all_buckets
                    .entry((pos.x.floor() as i32 >> 6, pos.z.floor() as i32 >> 6))
                    .or_default()
                    .push(idx);
            }
            all_snapshots.push(PlayerViewSnapshot {
                player,
                entity_id: entity.entity_id,
                pos,
                watched,
                view_distance,
            });
        }

        // Flush coalesced player moves to already-paired viewers BEFORE pairing new viewers
        // and BEFORE flushing recovering slow viewers, so neither newly paired nor recovering
        // viewers receive a relative delta on top of an absolute snapshot of the new position.
        let observed_packets = world.server.upgrade().is_some_and(|server| {
            server
                .plugin_manager
                .has_handlers::<crate::plugin::server::packet::PacketSentEvent>()
        });
        if !regional && !observed_packets && players.len() >= 16 {
            const DEFER_AT: usize = 64 * 1024;
            let player_count = players.len();
            let shards: Vec<PlayerMoveShard> = tracked_entities
                .par_iter()
                .fold(
                    || (Vec::new(), Vec::new()),
                    |(mut local, mut bedrock_moves): PlayerMoveShard, tracked| {
                        RegionContext::with_optional(None, || {
                            if tracked.entity.get_player().is_none() {
                                return;
                            }
                            let Some(pending) = tracked.take_pending_player_move_encoded(world)
                            else {
                                return;
                            };
                            if let Some(bedrock) = pending.bedrock {
                                bedrock_moves.push((tracked.clone(), bedrock));
                            }
                            let Some((first, second)) = pending.java else {
                                return;
                            };
                            let seq = pending.seq;
                            let viewers = tracked
                                .seen_by
                                .read()
                                .unwrap_or_else(PoisonError::into_inner);
                            if viewers.is_empty() {
                                return;
                            }
                            if local.is_empty() {
                                local.resize_with(player_count, Vec::new);
                            }
                            for (viewer_uuid, viewer) in viewers.iter() {
                                if viewer.spawn_move_seq.load(Ordering::Acquire) >= seq {
                                    continue;
                                }
                                let Some(client) = viewer.player.client.java() else {
                                    continue;
                                };
                                let state = viewer.position_sync.load();
                                if state == PositionSync::Deferred {
                                    continue;
                                }
                                if state != PositionSync::Current
                                    || (client.version.load() == CURRENT_MC_VERSION
                                        && client.pending_bytes.load(Relaxed) >= DEFER_AT)
                                {
                                    viewer.position_sync.store(PositionSync::Deferred);
                                    tracked.deferred_player_moves.store(true, Ordering::Release);
                                    continue;
                                }
                                if client.version.load() == CURRENT_MC_VERSION {
                                    if let Some(&idx) = snapshot_by_uuid.get(viewer_uuid) {
                                        let slot = &mut local[idx];
                                        slot.push(first.clone());
                                        if let Some(second) = &second {
                                            slot.push(second.clone());
                                        }
                                    } else {
                                        client.try_enqueue_unobserved_pair(
                                            first.clone(),
                                            second.clone(),
                                        );
                                    }
                                } else {
                                    client.try_enqueue_packet(first.clone());
                                    if let Some(second) = &second {
                                        client.try_enqueue_packet(second.clone());
                                    }
                                }
                            }
                        });
                        (local, bedrock_moves)
                    },
                )
                .filter(|(local, bedrock)| !local.is_empty() || !bedrock.is_empty())
                .collect();

            let mut bedrock_moves = Vec::new();
            let mut java_shards = Vec::new();
            for (local, mut bedrock) in shards {
                if !local.is_empty() {
                    java_shards.push(local);
                }
                bedrock_moves.append(&mut bedrock);
            }

            if !java_shards.is_empty() {
                let mut per_viewer = java_shards.pop().unwrap_or_default();
                for shard in java_shards {
                    for (dst, mut src) in per_viewer.iter_mut().zip(shard) {
                        dst.append(&mut src);
                    }
                }
                per_viewer
                    .into_par_iter()
                    .enumerate()
                    .for_each(|(idx, packets)| {
                        if packets.is_empty() {
                            return;
                        }
                        if let Some(client) = players[idx].client.java() {
                            client.try_enqueue_unobserved_batch(packets);
                        }
                    });
            }

            for (tracked, bedrock) in bedrock_moves {
                tracked.send_to_tracking_players_bedrock(&bedrock, world);
            }

            tracked_entities.par_iter().for_each(|tracked| {
                if tracked.entity.get_player().is_some() {
                    RegionContext::with_optional(None, || tracked.flush_player_moves(world));
                }
            });
        } else {
            let flush_player_move = |tracked: &Arc<TrackedEntity>| {
                if tracked.entity.get_player().is_some() {
                    tracked.send_pending_player_move(world);
                    tracked.flush_player_moves(world);
                }
            };
            if regional {
                tracked_entities.iter().for_each(flush_player_move);
            } else {
                tracked_entities.par_iter().for_each(|tracked| {
                    RegionContext::with_optional(None, || flush_player_move(tracked));
                });
            }
        }

        let mut entity_moved = vec![false; tracked_entities.len()];
        let update_position = |(tracked, moved_slot): (&Arc<TrackedEntity>, &mut bool)| {
            let new_pos = chunk_section_from_pos(&tracked.entity.get_entity().block_pos.load());
            let old_pos = tracked.last_section_pos.load();
            let section_changed = old_pos != new_pos;
            let sub_section_moved = tracked.pos_dirty.swap(false, Relaxed);
            if !section_changed && !sub_section_moved {
                None
            } else {
                *moved_slot = true;
                let chunk_changed = old_pos.x != new_pos.x || old_pos.z != new_pos.z;
                tracked.update_players_from_index(
                    &all_snapshots,
                    &snapshot_by_uuid,
                    &all_buckets,
                    max_vd,
                    chunk_changed,
                );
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
            let build_moved_index = moved_player_ids.len() > 8;
            let mut moved_snapshots: Vec<PlayerViewSnapshot<'_>> =
                Vec::with_capacity(moved_player_ids.len());
            let mut moved_by_uuid: FxHashMap<Uuid, usize> = if build_moved_index {
                FxHashMap::with_capacity_and_hasher(
                    moved_player_ids.len(),
                    rustc_hash::FxBuildHasher,
                )
            } else {
                FxHashMap::default()
            };
            let mut moved_buckets: FxHashMap<(i32, i32), Vec<usize>> = FxHashMap::default();
            let mut moved_max_vd: i32 = 0;
            for snap in &all_snapshots {
                if moved_player_ids.contains(&snap.entity_id) {
                    let idx = moved_snapshots.len();
                    moved_max_vd = moved_max_vd.max(snap.view_distance);
                    if build_moved_index {
                        moved_by_uuid.insert(snap.player.gameprofile.id, idx);
                        moved_buckets
                            .entry((
                                snap.pos.x.floor() as i32 >> 6,
                                snap.pos.z.floor() as i32 >> 6,
                            ))
                            .or_default()
                            .push(idx);
                    }
                    moved_snapshots.push(*snap);
                }
            }
            let update_player = |(tracked, &moved): (&Arc<TrackedEntity>, &bool)| {
                if !moved {
                    tracked.update_players_from_index(
                        &moved_snapshots,
                        &moved_by_uuid,
                        &moved_buckets,
                        moved_max_vd,
                        false,
                    );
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
        tracked.update_players_from_index(
            &[snapshot],
            &FxHashMap::from_iter([(player.gameprofile.id, 0)]),
            &FxHashMap::default(),
            1,
            false,
        );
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

    #[tokio::test]
    async fn pair_new_player_and_single_chunk_update_filter_by_watched_section()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let near_chunk = Vector2::new(0, 0);
        let edge_chunk = Vector2::new(2, 0);
        let far_chunk = Vector2::new(20, 0);

        let (viewer, _peer_v) = java_sound_recipient(&server, &world, "Viewer")?;
        let (near_player, _peer_n) = java_sound_recipient(&server, &world, "NearPlayer")?;
        let (far_player, _peer_f) = java_sound_recipient(&server, &world, "FarPlayer")?;

        viewer.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
        near_player
            .get_entity()
            .set_pos(Vector3::new(10.0, 64.0, 8.0));
        far_player
            .get_entity()
            .set_pos(Vector3::new(f64::from(far_chunk.x * 16 + 8), 64.0, 8.0));

        let watched = Cylindrical::new(near_chunk, std::num::NonZeroU8::new(4).unwrap());
        viewer.watched_section.store(watched);
        viewer
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(near_chunk);
        viewer
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(edge_chunk);

        let near_cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(6.0, 64.0, 8.0),
            &EntityType::COW,
        ));
        let far_cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(f64::from(far_chunk.x * 16 + 6), 64.0, 8.0),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(near_cow.clone()));
        assert!(world.add_entity_silent(far_cow.clone()));
        world
            .entity_tracker
            .add_entity(&(near_player.clone() as Arc<dyn EntityBase>), &world);
        world
            .entity_tracker
            .add_entity(&(far_player.clone() as Arc<dyn EntityBase>), &world);

        let near_tracked = world
            .entity_tracker
            .get_tracked_entity(near_cow.get_entity().entity_id)
            .ok_or("missing near_cow tracker")?;
        let far_tracked = world
            .entity_tracker
            .get_tracked_entity(far_cow.get_entity().entity_id)
            .ok_or("missing far_cow tracker")?;
        let near_player_tracked = world
            .entity_tracker
            .get_tracked_entity(near_player.entity_id())
            .ok_or("missing near_player tracker")?;
        let far_player_tracked = world
            .entity_tracker
            .get_tracked_entity(far_player.entity_id())
            .ok_or("missing far_player tracker")?;

        near_tracked.forget_player(&viewer);
        near_player_tracked.forget_player(&viewer);
        world
            .entity_tracker
            .pair_new_player_with_tracked_entities(&viewer, &world);
        assert!(near_tracked.is_seen_by(&viewer.gameprofile.id));
        assert!(near_player_tracked.is_seen_by(&viewer.gameprofile.id));
        assert!(!far_tracked.is_seen_by(&viewer.gameprofile.id));
        assert!(!far_player_tracked.is_seen_by(&viewer.gameprofile.id));

        // Single-chunk update pairs a newly arrived mob and player in that chunk.
        far_cow
            .get_entity()
            .set_pos(Vector3::new(f64::from(edge_chunk.x * 16 + 4), 64.0, 8.0));
        far_player
            .get_entity()
            .set_pos(Vector3::new(f64::from(edge_chunk.x * 16 + 6), 64.0, 8.0));
        world
            .entity_tracker
            .update_player_chunks(&viewer, &world, &[edge_chunk]);
        assert!(far_tracked.is_seen_by(&viewer.gameprofile.id));
        assert!(far_player_tracked.is_seen_by(&viewer.gameprofile.id));

        server.shutdown().await;
        Ok(())
    }
}
