use std::cell::Cell;
use std::collections::hash_map::Entry;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{self, Relaxed},
};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};

use bytes::{BufMut, Bytes};
use crossbeam::atomic::AtomicCell;
use dashmap::DashMap;
use pumpkin_data::entity::EntityType;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::bedrock::client::CSetActorMotion;
use pumpkin_protocol::bedrock::client::move_actor_delta::{
    CMoveActorDelta, MOVE_ACTOR_DELTA_FLAG_HAS_HEAD_YAW, MOVE_ACTOR_DELTA_FLAG_HAS_PITCH,
    MOVE_ACTOR_DELTA_FLAG_HAS_X, MOVE_ACTOR_DELTA_FLAG_HAS_Y, MOVE_ACTOR_DELTA_FLAG_HAS_YAW,
    MOVE_ACTOR_DELTA_FLAG_HAS_Z, MOVE_ACTOR_DELTA_FLAG_ON_GROUND,
};
use pumpkin_protocol::bedrock::client::remove_actor::CRemoveActor;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_long::VarLong;
use pumpkin_protocol::codec::var_ulong::VarULong;
use pumpkin_protocol::java::client::play::{
    CEntityPositionSync, CEntityVelocity, CHeadRot, CMoveMinecartAlongTrack, CRemoveEntities,
    CSetEntityMetadata, CSetEquipment, CUpdateEntityPos, CUpdateEntityPosRot, CUpdateEntityRot,
    Metadata, MinecartStep,
};
use pumpkin_protocol::ser::{NetworkReadExt, WritingError};
use pumpkin_protocol::serial::PacketRead;
use pumpkin_protocol::{BClientPacket, ClientPacket, Packet, packet::MultiVersionJavaPacket};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{pack_degrees, position::chunk_section_from_pos};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::player::Player;
use crate::entity::vehicle::boat::BoatEntity;
use crate::entity::{Entity, EntityBase};
use crate::net::ClientPlatform;
use crate::net::java::JavaClient;
use crate::world::World;
use crate::world::chunker::get_view_distance;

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

struct TrackingUpdate<'a> {
    entity: &'a Entity,
    world: &'a World,
    position: Vector3<f64>,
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

pub struct TrackedEntity {
    pub entity: Arc<dyn EntityBase>,
    pub entity_id: i32,
    pub tracking_range: u32,
    pub update_interval: u32,
    pub track_deltas: bool,
    seen_by: RwLock<FxHashMap<Uuid, TrackingViewer>>,
    next_viewer_generation: AtomicU64,
    retired: AtomicBool,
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

struct PassengerPairingRetry {
    viewer: Weak<Player>,
    session: ViewerSession,
    rider_side: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassengerSnapshot {
    Finished,
    Changed,
    Busy,
}

#[derive(Clone)]
struct TrackingViewer {
    player: Arc<Player>,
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
        let pos = base.pos.load();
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
            retired: AtomicBool::new(false),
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

    fn bedrock_watchers_snapshot(&self) -> Vec<TrackingViewer> {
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
            (viewer.player, session)
        })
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
        };
        self.send_bedrock_move(&update);
        if update.lock_if_current().is_none() {
            return;
        }
        let interval = self.update_interval.max(1);
        let force_position = entity.sync_position.swap(false, Ordering::SeqCst);
        let tick = if force_position {
            // Java `UpdateInterval.nextInterval` advances even when this tick was due.
            let next_interval = |tick: u32| tick.wrapping_add(interval - tick % interval);
            let previous = self
                .tick_count
                .update(Relaxed, Relaxed, |tick| next_interval(tick).wrapping_add(1));
            next_interval(previous)
        } else {
            self.tick_count.fetch_add(1, Relaxed)
        };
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
                entity.last_sent_pos.store(update.position);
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
            self.send_motion(&update, needs_sync);
        }
        // Java `CHeadRot` is per-tick. Bedrock watchers of this entity get head yaw from
        // `send_bedrock_move` (`MoveActorDelta` HAS_HEAD_YAW), not from this packet.
        let head_yaw = pack_degrees(entity.head_yaw.load());
        let repair = self.java_head_yaw_needs_repair.swap(false, Relaxed);
        if repair || head_yaw != entity.last_sent_head_yaw.load(Relaxed) {
            let sent =
                self.send_java_update(&CHeadRot::new(VarInt(self.entity_id), head_yaw), &update);
            if let Some(_motion_guard) = update.lock_if_current()
                && (!repair || sent)
            {
                entity.last_sent_head_yaw.store(head_yaw, Relaxed);
            } else {
                self.java_head_yaw_needs_repair.store(true, Relaxed);
            }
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
        entity.last_sent_pos.store(update.position);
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
            self.send_motion(update, needs_sync);
        }
        let sent = sync.is_none_or(|sync| self.send_move(update, sync, yaw, pitch, on_ground));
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
                entity.last_sent_pos.store(update.position);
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
        let pos = update.position;
        let base = update.entity.last_sent_pos.load();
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
            return self.send_java_update(&CMoveMinecartAlongTrack::new(id, steps), update);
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
            self.send_java_update(&CMoveMinecartAlongTrack::new(id, &[step]), update)
        } else {
            true
        }
    }

    fn send_motion(&self, update: &TrackingUpdate<'_>, explicit: bool) {
        let entity = update.entity;
        let repair = self.velocity_needs_repair.swap(false, Relaxed);
        if repair || entity.velocity_changed_since_sent() {
            let velocity = entity.velocity.load();
            let java_sent = self.send_java_update(
                &CEntityVelocity::new(VarInt(self.entity_id), velocity),
                update,
            );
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
                (viewer.player, impulse)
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
            if let Some(recipient) = recipient {
                self.enqueue_bedrock_impulse(&recipient, update, boat, impulse);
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
    ) -> bool {
        let id = VarInt(self.entity_id);
        match sync {
            MoveSync::Pos(delta) => {
                self.send_java_update(&CUpdateEntityPos::new(id, delta, on_ground), update)
            }
            MoveSync::Rot => {
                self.send_java_update(&CUpdateEntityRot::new(id, yaw, pitch, on_ground), update)
            }
            MoveSync::PosRot(delta) => self.send_java_update(
                &CUpdateEntityPosRot::new(id, delta, yaw, pitch, on_ground),
                update,
            ),
            MoveSync::Absolute => {
                let entity = update.entity;
                let head_yaw = entity.head_yaw.load();
                let sent = self.send_java_update(
                    &CEntityPositionSync::new(
                        id,
                        update.position,
                        entity.velocity.load(),
                        entity.yaw.load(),
                        entity.pitch.load(),
                        head_yaw,
                        on_ground,
                    ),
                    update,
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

    fn insert_viewer(&self, player: &Arc<Player>) -> Option<ViewerSession> {
        use std::collections::hash_map::Entry;

        let viewer = player.gameprofile.id;
        // Insertion must be ordered with a despawn validated after its observers.
        let _pairing = self.lock_pairing_transitions();
        let mut viewers = self
            .seen_by
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.retired.load(Relaxed) || self.entity.get_entity().is_removed() {
            return None;
        }
        let Entry::Vacant(entry) = viewers.entry(viewer) else {
            return None;
        };
        let generation = self.next_viewer_generation.fetch_add(1, Relaxed);
        entry.insert(TrackingViewer {
            player: player.clone(),
            generation,
        });
        if player.client.bedrock().is_some() {
            self.bedrock_watchers.fetch_add(1, Relaxed);
        }
        Some(ViewerSession { viewer, generation })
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

    fn send_boat_spawn(&self, player: &Player, session: ViewerSession) {
        let lock_current = || self.lock_pairing_session(session);
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                self.entity.send_java_spawn_packets(client, &mut |data| {
                    if lock_current().is_some() {
                        client.try_enqueue_packet_data_filtering(data, lock_current, Some);
                    }
                });
            }
            ClientPlatform::Bedrock(client) => {
                self.entity
                    .send_bedrock_spawn_packets(client, true, &mut |data| {
                        if lock_current().is_some() {
                            client.try_enqueue_packet_data_filtering(data, lock_current, Some);
                        }
                    });
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn send_java_player_pairing_spawn(
        &self,
        rider: &Player,
        client: &JavaClient,
        session: ViewerSession,
    ) {
        let entity = rider.get_entity();
        let world = entity.world.load_full();
        // Players use the default spawn sequence, with the queued spawn's exact baseline.
        let Some(spawn_position) = entity.emit_java_spawn(
            client,
            rider.java_spawn_metadata(CURRENT_MC_VERSION),
            |data| {
                let mut queued = false;
                client.try_enqueue_packet_data_projecting(
                    data,
                    || self.lock_pairing_session(session),
                    |data, _, guard| guard.as_ref().map(|_| data),
                    |_, primary, _| queued |= primary,
                );
                queued
            },
        ) else {
            return;
        };
        let position = entity.pos.load();
        if position == spawn_position {
            return;
        }
        // A dismount can correct a newly registered viewer during the spawn callback, before
        // the client knows this entity. Repair the baseline after the spawn has reached the queue.
        let packet = |position| {
            CEntityPositionSync::new(
                self.entity_id.into(),
                position,
                entity.velocity.load(),
                entity.yaw.load(),
                entity.pitch.load(),
                entity.head_yaw.load(),
                entity.on_ground.load(Relaxed),
            )
        };
        let native = client.version.load() == CURRENT_MC_VERSION;
        let lock_current = || {
            let awaiting = rider
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if entity.is_removed()
                || !Arc::ptr_eq(&world, &entity.world.load())
                || (!native && entity.pos.load() != position)
            {
                return None;
            }
            Some((awaiting, self.lock_pairing_session(session)?))
        };

        if let Ok(data) = client.serialize_packet(&packet(position)) {
            client.try_enqueue_packet_data_projecting(
                data,
                lock_current,
                |data, primary, guard| {
                    guard.as_ref()?;
                    if primary && native {
                        // Relative moves sent during the callback precede this absolute update.
                        client.serialize_packet(&packet(entity.pos.load())).ok()
                    } else {
                        Some(data)
                    }
                },
                |_, _, _| {},
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    pub fn add_pairing(&self, player: &Arc<Player>) {
        let Some(session) = self.insert_viewer(player) else {
            return;
        };
        if self.entity.get_entity().entity_type.boat.is_some() {
            self.send_boat_spawn(player, session);
        } else if let Some(rider) = self.entity.get_player()
            && let Some(client) = player.client.java()
        {
            self.send_java_player_pairing_spawn(rider, client, session);
        } else {
            player.client.try_enqueue_spawn_packet(&self.entity);
        }
        if self.lock_pairing_session(session).is_none() {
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
                if let Ok(packet_data) =
                    JavaClient::serialize_packet_for_version(&meta_packet, version)
                {
                    client.try_enqueue_packet(packet_data);
                }

                let head_yaw = target_entity.head_yaw.load();
                // TODO: use `pumpkin_util::math::pack_degrees`.
                let head_rot_packet = CHeadRot::new(
                    target_id.into(),
                    (head_yaw * 256.0 / 360.0).rem_euclid(256.0) as u8,
                );
                if let Ok(data) = client.serialize_packet(&head_rot_packet) {
                    client.try_enqueue_packet(data);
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
                client.try_enqueue_packet(data);
            }
        }

        let vel = self.entity.get_entity().velocity.load();
        if vel.length_squared() > 1e-4 {
            match player.client.as_ref() {
                ClientPlatform::Java(client) => {
                    let motion = CEntityVelocity::new(self.entity_id.into(), vel);
                    if let Ok(data) = client.serialize_packet(&motion) {
                        client.try_enqueue_packet(data);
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
                        client.try_enqueue_packet(data);
                    }
                }
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        if let ClientPlatform::Java(client) = player.client.as_ref() {
            let version = CURRENT_MC_VERSION;
            if let Some(non_default) = self
                .entity
                .get_entity()
                .synched_data
                .get_non_default_values_for_version(&version)
            {
                let packet = CSetEntityMetadata::new(self.entity_id.into(), non_default);
                if let Ok(packet_data) = JavaClient::serialize_packet_for_version(&packet, version)
                {
                    client.try_enqueue_packet(packet_data);
                }
            }
        }

        if let Some(living) = self.entity.get_living_entity() {
            if let Ok(equipment_guard) = living.entity_equipment.try_lock() {
                let mut equipment_list = Vec::new();
                for (slot, item_stack) in &equipment_guard.equipment {
                    if !item_stack.is_empty() {
                        equipment_list.push((slot.discriminant(), item_stack.clone()));
                    }
                }
                if !equipment_list.is_empty() {
                    match player.client.as_ref() {
                        ClientPlatform::Java(client) => {
                            let equipment: Vec<(i8, ItemStackSerializer)> = equipment_list
                                .iter()
                                .map(|(slot, stack)| {
                                    (*slot, ItemStackSerializer::from(stack.clone()))
                                })
                                .collect();
                            let packet = CSetEquipment::new(self.entity_id.into(), equipment);
                            if let Ok(data) = client.serialize_packet(&packet) {
                                client.try_enqueue_packet(data);
                            }
                        }
                        ClientPlatform::Bedrock(client) => {
                            use pumpkin_data::data_component_impl::EquipmentSlot;
                            use pumpkin_protocol::bedrock::{
                                client::{
                                    mob_armor_equipment::CMobArmorEquipment,
                                    mob_equipment::CMobEquipment,
                                },
                                network_item::NetworkItemStackDescriptor,
                            };

                            if let Some(main_hand) =
                                equipment_guard.equipment.get(&EquipmentSlot::MAIN_HAND)
                                && !main_hand.is_empty()
                            {
                                let pkt = CMobEquipment {
                                    target_runtime_id: (self.entity_id as u64).into(),
                                    item: main_hand.into(),
                                    slot: 0,
                                    selected_slot: 0,
                                    container_id: 0,
                                };
                                if let Ok(data) = client.serialize_packet(&pkt) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                            if let Some(off_hand) =
                                equipment_guard.equipment.get(&EquipmentSlot::OFF_HAND)
                                && !off_hand.is_empty()
                            {
                                let pkt = CMobEquipment {
                                    target_runtime_id: (self.entity_id as u64).into(),
                                    item: off_hand.into(),
                                    slot: 0,
                                    selected_slot: 0,
                                    container_id: 119,
                                };
                                if let Ok(data) = client.serialize_packet(&pkt) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                            let get_desc = |slot: &EquipmentSlot| {
                                equipment_guard.equipment.get(slot).map_or_else(
                                    NetworkItemStackDescriptor::default,
                                    NetworkItemStackDescriptor::from,
                                )
                            };
                            let has_armor = [
                                &EquipmentSlot::HEAD,
                                &EquipmentSlot::CHEST,
                                &EquipmentSlot::LEGS,
                                &EquipmentSlot::FEET,
                                &EquipmentSlot::BODY,
                            ]
                            .into_iter()
                            .any(|s| {
                                equipment_guard
                                    .equipment
                                    .get(s)
                                    .is_some_and(|stack| !stack.is_empty())
                            });
                            if has_armor {
                                let armor = CMobArmorEquipment {
                                    target_runtime_id: (self.entity_id as u64).into(),
                                    head: get_desc(&EquipmentSlot::HEAD),
                                    chest: get_desc(&EquipmentSlot::CHEST),
                                    legs: get_desc(&EquipmentSlot::LEGS),
                                    feet: get_desc(&EquipmentSlot::FEET),
                                    body: get_desc(&EquipmentSlot::BODY),
                                };
                                if let Ok(data) = client.serialize_packet(&armor) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                        }
                        ClientPlatform::SimulatedPlayer(_) => {}
                    }
                }
            }

            if let Ok(effects_guard) = living.active_effects.try_lock() {
                for effect in effects_guard.values() {
                    let (je_packet, be_packet) = crate::entity::effect::effect_update_packets(
                        self.entity_id,
                        effect,
                        false,
                        pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD,
                    );
                    player
                        .client
                        .try_enqueue_packet_editioned(&je_packet, &be_packet);
                }
            }
        }

        self.send_pairing_passengers(player, session, false);
        self.send_pairing_passengers(player, session, true);
    }

    fn send_pairing_passengers(
        &self,
        player: &Arc<Player>,
        session: ViewerSession,
        rider_side: bool,
    ) {
        let bedrock = player.client.bedrock().is_some();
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
            let viewers = self.send_pairing_passenger_projection(
                carrier,
                player,
                session,
                paired_rider,
                prior_viewers.as_deref(),
                &outcome,
            );
            match outcome.get() {
                PassengerSnapshot::Changed if bedrock && !retried_change => {
                    retried_change = true;
                }
                PassengerSnapshot::Busy | PassengerSnapshot::Changed => break,
                PassengerSnapshot::Finished => {
                    let Some(viewers) = viewers else { return };
                    prior_viewers = Some(viewers);
                }
            }
        }
        self.defer_pairing_passengers(player, session, rider_side);
    }

    fn defer_pairing_passengers(
        &self,
        player: &Arc<Player>,
        session: ViewerSession,
        rider_side: bool,
    ) {
        if let Some(_pairing) = self.lock_pairing_session(session) {
            self.passenger_retries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    (session.viewer, rider_side),
                    PassengerPairingRetry {
                        viewer: Arc::downgrade(player),
                        session,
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
                self.send_pairing_passengers(&viewer, retry.session, retry.rider_side);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Both editions share the visible projection and callback snapshot."
    )]
    fn send_pairing_passenger_projection(
        &self,
        carrier: &Entity,
        player: &Player,
        session: ViewerSession,
        paired_rider: Option<i32>,
        prior_viewers: Option<&[(Arc<Self>, ViewerSession)]>,
        outcome: &Cell<PassengerSnapshot>,
    ) -> Option<Vec<(Arc<Self>, ViewerSession)>> {
        drop(self.lock_pairing_session(session)?);
        if carrier.is_removed() {
            if paired_rider.is_some() {
                outcome.set(self.pairing_carrier_status(carrier));
            }
            return None;
        }
        // Packet observers can change either link while pairing this carrier or its rider.
        let passengers = Self::try_lock_passenger_snapshot(carrier, outcome)?.clone();
        let ids: Vec<VarInt> = passengers
            .iter()
            .map(|p| VarInt(p.get_entity().entity_id))
            .collect();
        if ids.is_empty() || paired_rider.is_some_and(|rider_id| !ids.contains(&VarInt(rider_id))) {
            if paired_rider.is_some() {
                outcome.set(self.pairing_carrier_status(carrier));
            }
            return None;
        }
        let world = carrier.world.load();
        let mut counterpart_viewers = Vec::new();
        let mut visible = |id| {
            if id == self.entity_id || id == player.entity_id() {
                return true;
            }
            let Some(tracked) = world.entity_tracker.get_tracked_entity(id) else {
                return false;
            };
            let Some(session) = tracked.viewer_session(player) else {
                return false;
            };
            counterpart_viewers.push((tracked, session));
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
        if visible_ids.is_empty() {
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
            .chain(std::iter::once((self, session)))
            .collect();
        // Pairing snapshots can share a carrier or riders on different tracking threads.
        endpoints.sort_unstable_by_key(|(tracked, _)| tracked.entity_id);
        endpoints.dedup_by_key(|(tracked, _)| tracked.entity_id);
        let links =
            Self::pairing_passenger_links(carrier, player, &ids, &visible_ids, paired_rider);
        let visibility_shrank = Cell::new(false);
        carrier.send_passenger_update_to_if(
            &world,
            player,
            &ids,
            &visible_ids,
            &links,
            |link_rider, lock_rider| {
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
                let current = Self::try_lock_passenger_snapshot(carrier, outcome)?;
                let rider_vehicle = if lock_rider && paired_rider.is_some() {
                    Some(self.lock_pairing_rider_vehicle(carrier, outcome)?)
                } else {
                    None
                };
                if carrier.is_removed() {
                    return None;
                }
                if !current
                    .iter()
                    .map(|rider| VarInt(rider.get_entity().entity_id))
                    .eq(ids.iter().copied())
                {
                    outcome.set(PassengerSnapshot::Changed);
                    return None;
                }
                Some(((unseen, viewers, rider_vehicle), current))
            },
            Some,
        );
        // A despawn has no paired publication to repair the surviving Java riders.
        visibility_shrank.get().then_some(counterpart_viewers)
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

    fn pairing_passenger_links(
        carrier: &Entity,
        player: &Player,
        ids: &[VarInt],
        visible_ids: &[VarInt],
        paired_rider: Option<i32>,
    ) -> Vec<Option<pumpkin_protocol::bedrock::client::CSetActorLink>> {
        if player.client.bedrock().is_none() {
            return Vec::new();
        }
        ids.iter()
            .enumerate()
            .filter(|(_, id)| {
                visible_ids.contains(id) && paired_rider.is_none_or(|rider_id| id.0 == rider_id)
            })
            .map(|(index, id)| {
                Some(carrier.bedrock_passenger_link(id.0, if index == 0 { 1 } else { 2 }, false))
            })
            .collect()
    }

    fn lock_passenger_viewers<'a>(
        &self,
        world: &World,
        player: &Player,
        carrier_id: i32,
        endpoints: &[(&'a Self, ViewerSession)],
        link_rider: Option<i32>,
        visibility_shrank: &Cell<bool>,
    ) -> Option<Vec<impl Sized + 'a>> {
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
        let viewer = player.gameprofile.id;
        let viewers = self
            .seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tracked = viewers.get(&viewer)?;
        (!self.retired.load(Relaxed)
            && !self.entity.get_entity().is_removed()
            && std::ptr::eq(tracked.player.as_ref(), player))
        .then_some(ViewerSession {
            viewer,
            generation: tracked.generation,
        })
    }

    fn lock_pairing_transitions(&self) -> std::sync::MutexGuard<'_, ()> {
        self.entity
            .get_entity()
            .tracking_pairing_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn remove_pairing(&self, player: &Player) {
        if !self.remove_viewer(player) {
            return;
        }
        let world = self.entity.get_entity().world.load_full();
        self.send_removal(player, || self.lock_removal_if_unpaired(&world, player));
    }

    fn lock_removal_if_unpaired(
        &self,
        world: &World,
        player: &Player,
    ) -> Option<std::sync::MutexGuard<'_, ()>> {
        let pairing = self.lock_pairing_transitions();
        let seen = world
            .entity_tracker
            .get_tracked_entity(self.entity_id)
            .is_some_and(|tracked| tracked.is_seen_by(&player.gameprofile.id));
        (!seen && !self.is_seen_by(&player.gameprofile.id)).then_some(pairing)
    }

    fn send_removal<T>(&self, player: &Player, lock_if_current: impl FnOnce() -> Option<T>) {
        match player.client.as_ref() {
            ClientPlatform::Java(client) => {
                let ids = [self.entity_id.into()];
                if let Ok(data) = client.serialize_packet(&CRemoveEntities::new(&ids)) {
                    let version = client.version.load();
                    client.try_enqueue_packet_data_filtering(data, lock_if_current, |data| {
                        Self::without_java_removal(data, version, self.entity_id)
                    });
                }
            }
            ClientPlatform::Bedrock(client) => {
                let packet = CRemoveActor::new(VarLong(i64::from(self.entity_id)));
                if let Ok(data) = client.serialize_packet(&packet) {
                    client.try_enqueue_packet_data_if(
                        data,
                        CRemoveActor::PACKET_ID,
                        |mut payload| {
                            VarLong::read(&mut payload)
                                .is_ok_and(|id| id.0 == i64::from(self.entity_id))
                        },
                        lock_if_current,
                    );
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
        }
    }

    fn without_java_removal(
        data: Bytes,
        version: pumpkin_util::version::JavaMinecraftVersion,
        entity_id: i32,
    ) -> Option<Bytes> {
        use pumpkin_util::version::JavaMinecraftVersion;

        let mut payload = data.as_ref();
        if !payload
            .get_var_int()
            .is_ok_and(|id| id.0 == CRemoveEntities::to_id(version))
        {
            return Some(data);
        }
        if version == JavaMinecraftVersion::V_1_17 {
            let id = payload.get_var_int().ok()?;
            return (id.0 != entity_id && payload.is_empty()).then_some(data);
        }
        let legacy = version <= JavaMinecraftVersion::V_1_7_6;
        let count = if legacy {
            i32::from(payload.get_u8().ok()?)
        } else {
            payload.get_var_int().ok()?.0
        };
        let mut ids = Vec::new();
        for _ in 0..count {
            let id = if legacy {
                VarInt(payload.get_i32_be().ok()?)
            } else {
                payload.get_var_int().ok()?
            };
            if id.0 != entity_id {
                ids.push(id);
            }
        }
        if ids.is_empty() || !payload.is_empty() {
            None
        } else if ids.len() == count as usize {
            Some(data)
        } else {
            JavaClient::serialize_packet_for_version(&CRemoveEntities::new(&ids), version).ok()
        }
    }

    pub fn broadcast_removed(&self, world: &World) {
        let viewers = {
            let mut guard = self
                .seen_by
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.retired.store(true, Relaxed);
            self.bedrock_watchers.store(0, Relaxed);
            std::mem::take(&mut *guard)
        };
        for viewer in viewers.values() {
            self.send_removal(&viewer.player, || {
                self.lock_removal_if_unpaired(world, &viewer.player)
            });
        }
    }

    /// Vanilla `TrackedEntity.removePlayer`: despawn on the client, only if it was paired.
    pub fn remove_player(&self, player: &Player) {
        self.remove_pairing(player);
    }

    /// Forgets the player as a viewer without a removal packet; the client already dropped it.
    pub fn forget_player(&self, player: &Player) {
        self.remove_viewer(player);
    }

    fn remove_viewer(&self, player: &Player) -> bool {
        let mut viewers = self
            .seen_by
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Entry::Occupied(viewer) = viewers.entry(player.gameprofile.id) else {
            return false;
        };
        if !std::ptr::eq(viewer.get().player.as_ref(), player) {
            return false;
        }
        let viewer = viewer.remove();
        if viewer.player.client.bedrock().is_some() {
            self.bedrock_watchers.fetch_sub(1, Relaxed);
        }
        true
    }

    fn tracking_viewers(&self) -> Vec<TrackingViewer> {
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

    fn send_java_update<P: ClientPacket>(&self, packet: &P, update: &TrackingUpdate<'_>) -> bool {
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
            let sent =
                client.try_enqueue_entity_motion(packet, data.clone(), self.entity_id, || {
                    self.lock_viewer_generation_if_current(recipient, update, viewer.generation)
                });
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

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, packet: &P, _world: &World) {
        self.broadcast_tracking_java(packet, self.tracking_viewers().iter());
    }

    pub(crate) fn send_to_tracking_java_if<P: ClientPacket, G>(
        &self,
        packet: &P,
        lock_if_current: impl Fn() -> Option<G>,
    ) {
        let viewers = self.tracking_viewers();
        self.broadcast_tracking_java_if(
            packet,
            viewers
                .iter()
                .filter(|viewer| viewer.player.entity_id() != self.entity_id),
            lock_if_current,
        );
    }

    fn broadcast_tracking_java<'a, P: ClientPacket>(
        &self,
        packet: &P,
        viewers: impl Iterator<Item = &'a TrackingViewer>,
    ) {
        self.broadcast_tracking_java_if(packet, viewers, || Some(()));
    }

    fn broadcast_tracking_java_if<'a, P: ClientPacket, G>(
        &self,
        packet: &P,
        viewers: impl Iterator<Item = &'a TrackingViewer>,
        lock_if_current: impl Fn() -> Option<G>,
    ) {
        let mut packet_data = None;
        for viewer in viewers {
            let Some(client) = viewer.player.client.java() else {
                continue;
            };
            if lock_if_current().is_none() {
                break;
            }
            let data = match &packet_data {
                Some(data) => data,
                None => {
                    match JavaClient::serialize_packet_for_version(packet, CURRENT_MC_VERSION) {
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
                    }
                }
            };
            // Translation can change the pairing. Keep the guard only while queuing its output.
            client.try_enqueue_packet_data_filtering(
                data.clone(),
                || {
                    Some((
                        lock_if_current()?,
                        self.lock_pairing_session(viewer.session())?,
                    ))
                },
                |_| None,
            );
        }
    }

    fn broadcast_tracking_bedrock<'a, P: BClientPacket>(
        &self,
        packet: &P,
        viewers: impl Iterator<Item = &'a TrackingViewer>,
    ) {
        for viewer in viewers {
            let Some(client) = viewer.player.client.bedrock() else {
                continue;
            };
            match client.serialize_packet(packet) {
                Ok(data) => client.try_enqueue_packet_data_filtering(
                    data,
                    || self.lock_pairing_session(viewer.session()),
                    |_| None,
                ),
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
        self.broadcast_tracking_bedrock(packet, self.bedrock_watchers_snapshot().iter());
    }

    pub fn send_to_tracking_players_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        je_packet: &J,
        be_packet: &B,
        _world: &World,
    ) {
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

pub struct EntityTracker {
    pub entity_map: DashMap<i32, Arc<TrackedEntity>>,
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
                if base.is_removed() {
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

    pub fn update_all(&self, world: &World) {
        let players = world.players.load();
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

        let tracked_entities: Vec<Arc<TrackedEntity>> = self
            .entity_map
            .iter()
            .map(|entry| entry.value().clone())
            .collect();

        let mut entity_moved = vec![false; tracked_entities.len()];
        let moved_player_ids: FxHashSet<i32> = tracked_entities
            .par_iter()
            .zip(entity_moved.par_iter_mut())
            .filter_map(|(tracked, moved_slot)| {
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
            })
            .collect();

        if !moved_player_ids.is_empty() {
            let moved_snapshots: Vec<PlayerViewSnapshot<'_>> = all_snapshots
                .iter()
                .copied()
                .filter(|snap| moved_player_ids.contains(&snap.entity_id))
                .collect();
            tracked_entities
                .par_iter()
                .zip(entity_moved.par_iter())
                .for_each(|(tracked, &moved)| {
                    if !moved {
                        tracked.update_players_from_snapshots(&moved_snapshots, false);
                    }
                });
        }

        tracked_entities.par_iter().for_each(|tracked| {
            tracked
                .entity
                .get_entity()
                .flush_bedrock_flags(tracked.entity.as_ref());
            if tracked.entity.get_player().is_none() {
                tracked.send_changes(world);
            } else if tracked.entity.get_entity().synched_data.is_dirty() {
                tracked.entity.get_entity().send_dirty_entity_data();
            }
        });
    }
}

#[cfg(test)]
mod tests {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn boat_retries_tracking_until_the_viewers_last_position_is_correct() -> TestResult {
        let directory = tempfile::tempdir()?;
        let (server, world) = vehicle_world(&directory).await?;
        let (viewer, _peer) = java_rider(&server, &world, "BoatWatcher")?;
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
        assert_eq!(absolute_updates.load(Relaxed), 0);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        assert_eq!(absolute_updates.load(Relaxed), 1);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        assert_eq!(absolute_updates.load(Relaxed), 1);
        assert!(tracker.java_move_needs_repair.load(Relaxed));

        tracker.send_changes(&world);
        tracker.send_changes(&world);
        assert_eq!(absolute_updates.load(Relaxed), 2);
        assert!(!tracker.java_move_needs_repair.load(Relaxed));

        absolute_updates.store(0, Relaxed);
        boat.teleport(CENTER.add_raw(1.0, 0.0, 0.0), None, None, world.clone());
        assert_eq!(absolute_updates.load(Relaxed), 1);
        tracker.send_changes(&world);
        assert_eq!(absolute_updates.load(Relaxed), 2);
        assert!(!tracker.java_move_needs_repair.load(Relaxed));

        client.clear_player();
        world.level.shutdown().await;
        Ok(())
    }
}
