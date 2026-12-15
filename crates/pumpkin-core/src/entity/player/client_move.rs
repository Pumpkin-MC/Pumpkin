use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::entities::piston::PistonBlockEntity;
use pumpkin_data::BlockDirection;
use pumpkin_data::translation;
use pumpkin_protocol::bedrock::client::CMovePlayer;
use pumpkin_protocol::java::client::play::{
    CEntityPositionSync, CHeadRot, CPlayerPosition, CSetCamera, CUpdateEntityPos,
    CUpdateEntityPosRot, CUpdateEntityRot,
};
use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::GameMode;
use pumpkin_util::math::{vector3::Vector3, wrap_degrees};
use pumpkin_util::text::TextComponent;

use crate::entity::{EntityBase, MoverType};
use crate::net::{ClientPlatform, DisconnectReason};
use crate::plugin::player::player_input::PlayerInputEvent;
use crate::plugin::player::player_move::PlayerMoveEvent;
use crate::plugin::player::player_toggle_flight_event::PlayerToggleFlightEvent;
use crate::plugin::player::player_toggle_sneak_event::PlayerToggleSneakEvent;
use crate::plugin::player::player_toggle_sprint_event::PlayerToggleSprintEvent;
use crate::server::Server;
use crate::world::chunker;

use super::Player;
use super::statistics::StatisticCategory;

/// One client move this tick, from Java `ServerboundMovePlayerPacket` or Bedrock `PlayerAuthInput`.
#[derive(Clone, Copy)]
pub struct ClientMove {
    pub position: Option<Vector3<f64>>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub head_yaw: Option<f32>,
    pub on_ground: bool,
    pub horizontal_collision: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientMoveOutcome {
    Applied,
    Rejected,
    Ignored,
}

impl Player {
    const fn clamp_horizontal(pos: f64) -> f64 {
        pos.clamp(-3.0E7, 3.0E7)
    }

    const fn clamp_vertical(pos: f64) -> f64 {
        pos.clamp(-2.0E7, 2.0E7)
    }

    fn packed_rot(degrees: f32) -> u8 {
        (degrees * 256.0 / 360.0).rem_euclid(256.0) as u8
    }

    pub(crate) fn accepts_mount_input(&self, client_tick: u64) -> bool {
        self.bedrock_mount_input.load().is_none_or(|frame| {
            frame.revision != self.get_entity().riding_revision()
                || frame.teleport_id != self.teleport_id_count.load(Ordering::Acquire)
                || frame.client_tick < client_tick
        })
    }

    /// Vanilla `ServerGamePacketListenerImpl.handlePlayerInput`
    pub fn apply_client_input(&self, server: &Arc<Server>, input: i8) {
        let revision = self.get_entity().riding_revision();
        let teleport = self.teleport_id_count.load(Ordering::Acquire);
        self.apply_client_input_if(server, input, || {
            self.client.bedrock().is_none()
                || (self.get_entity().riding_revision() == revision
                    && self.teleport_id_count.load(Ordering::Acquire) == teleport)
        });
    }

    pub(crate) fn apply_client_input_if(
        &self,
        server: &Arc<Server>,
        input: i8,
        current: impl Fn() -> bool,
    ) {
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        let entity = self.get_entity();
        let mount_input = self.client.bedrock().map(|client| {
            let previous = self.bedrock_mount_input.load();
            let mut frame = super::MountInput {
                client_tick: client.input_tick.load(Ordering::Acquire),
                revision: entity.riding_revision(),
                teleport_id: self.teleport_id_count.load(Ordering::Acquire),
                tick: self.tick_counter.load(Ordering::Relaxed),
                flags: input,
                saddle_revision: self.controlled_saddle(),
                jump_hold: 0,
                released_jump: None,
            };
            let last = previous.filter(|old| {
                old.saddle_revision == frame.saddle_revision
                    && old.revision == frame.revision
                    && old.teleport_id == frame.teleport_id
                    && self.bedrock_input_is_recent(old.tick)
            });
            let held = last.map_or(0, |old| old.jump_hold);
            frame.released_jump = last.and_then(|old| old.released_jump);
            if frame.saddle_revision.is_some() && input & SPlayerInput::JUMP != 0 {
                frame.jump_hold = held.saturating_add(1);
            } else if held > 0 {
                frame.released_jump = Some((held, frame.client_tick));
            }
            (frame, previous)
        });
        if !current() {
            return;
        }
        let mut input_event = PlayerInputEvent::new(player.clone(), format!("{input:b}"));
        input_event = server.plugin_manager.fire_blocking(server, input_event);
        if input_event.cancelled || !current() {
            return;
        }

        // A listener can process another packet before returning. Never replace
        // a newer frame or restore input cleared by a movement lock.
        if let Some((mut frame, previous)) = mount_input
            && let Err(actual) = self
                .bedrock_mount_input
                .compare_exchange(previous, (!self.is_movement_locked()).then_some(frame))
        {
            // Travel can consume the previous release during PlayerInputEvent.
            // Accept only that change and never replay the consumed release.
            let Some(mut consumed) = previous else {
                return;
            };
            let Some(release) = consumed.released_jump.take() else {
                return;
            };
            if actual != Some(consumed) || !current() {
                return;
            }
            // The new release can have the same strength as the consumed one.
            if frame.released_jump == Some(release) {
                frame.released_jump = None;
            }
            if self
                .bedrock_mount_input
                .compare_exchange(actual, (!self.is_movement_locked()).then_some(frame))
                .is_err()
            {
                return;
            }
        }
        self.last_input.store(input, Ordering::Relaxed);

        let sneak = input & SPlayerInput::SNEAK != 0;
        if sneak
            && self.gamemode.load() == GameMode::Spectator
            && self.camera_target_id.load().is_some()
        {
            self.camera_target_id.store(None);
            self.try_send_client_packet(&CSetCamera::new(self.entity_id().into()));
        }

        if !current() {
            return;
        }
        if entity.is_sneaking() != sneak {
            send_cancellable_blocking! {{
                server;
                PlayerToggleSneakEvent::new(player, sneak);
                'after: {
                    if !current() {
                        return;
                    }
                    entity.set_sneaking(event.is_sneaking);
                    if event.is_sneaking && self.client.bedrock().is_some() && current() {
                        dismount_if_riding(entity);
                    }
                }
            }}
        } else if sneak && self.client.bedrock().is_some() {
            dismount_if_riding(entity);
        }
    }

    /// Vanilla `ServerboundPlayerCommandPacket` start/stop sprinting
    pub fn apply_sprint_input(&self, server: &Arc<Server>, sprinting: bool) {
        if self.get_entity().is_sprinting() == sprinting {
            return;
        }
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        send_cancellable_blocking! {{
            server;
            PlayerToggleSprintEvent::new(player, sprinting);
            'after: {
                self.set_sprinting(event.is_sprinting);
                self.update_player_pose();
            }
        }}
    }

    /// Vanilla `ServerboundPlayerAbilitiesPacket` flying bit
    pub fn apply_flight_input(&self, server: &Arc<Server>, flying: bool) {
        let (is_flying, allow_flying) = {
            let abilities = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (abilities.flying, abilities.allow_flying)
        };
        let new_flying = flying && allow_flying;
        if is_flying == new_flying {
            return;
        }
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        send_cancellable_blocking! {{
            server;
            PlayerToggleFlightEvent::new(player, new_flying);
            'after: {
                if event.is_flying {
                    self.living_entity.entity.fall_distance.store(0.0);
                }
                self.abilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).flying = event.is_flying;
                self.send_abilities_update();
            }
            'cancelled: {
                self.send_abilities_update();
            }
        }}
    }

    /// Snap the client back. Vanilla `ServerGamePacketListenerImpl.teleport` used when a move is refused.
    pub fn reject_client_move(&self) {
        let entity = self.get_entity();
        let position = entity.pos.load();
        let teleport_id = self.teleport_id_count.fetch_add(1, Ordering::Relaxed) + 1;
        if !matches!(
            self.client.as_ref(),
            ClientPlatform::Java(c)
                if c.version.load() < pumpkin_util::version::JavaMinecraftVersion::V_1_9
        ) {
            *self
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((teleport_id.into(), position));
        }
        match self.client.as_ref() {
            ClientPlatform::Java(_) => {
                self.try_send_client_packet(&CPlayerPosition::new(
                    teleport_id.into(),
                    position,
                    Vector3::new(0.0, 0.0, 0.0),
                    entity.yaw.load(),
                    entity.pitch.load(),
                    Vec::new(),
                ));
            }
            ClientPlatform::Bedrock(client) => {
                self.send_requested_bedrock_teleport(client, teleport_id, position);
            }
            ClientPlatform::SimulatedPlayer(_) => {
                *self
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
    }

    /// Vanilla `handlePlayerPositionChange`. Does not write `Entity.velocity`; that stays server
    /// owned (`deltaMovement`). Client motion this tick is `Entity.movement`.
    #[allow(clippy::too_many_lines)]
    pub fn apply_client_move(
        &self,
        server: &Arc<Server>,
        requested: ClientMove,
    ) -> ClientMoveOutcome {
        if !self.has_client_loaded() {
            return ClientMoveOutcome::Ignored;
        }

        if requested
            .position
            .is_some_and(|p| !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()))
            || requested.yaw.is_some_and(|yaw| !yaw.is_finite())
            || requested.pitch.is_some_and(|pitch| !pitch.is_finite())
            || requested.head_yaw.is_some_and(|yaw| !yaw.is_finite())
        {
            self.kick_invalid_movement();
            return ClientMoveOutcome::Rejected;
        }

        // Vanilla `absSnapRotationTo` while awaiting a teleport: look only.
        if self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            self.apply_and_broadcast_look(requested);
            return ClientMoveOutcome::Ignored;
        }

        let entity = self.get_entity();
        let last_pos = entity.pos.load();
        let mut target = requested.position.map(|pos| {
            Vector3::new(
                Self::clamp_horizontal(pos.x),
                Self::clamp_vertical(pos.y),
                Self::clamp_horizontal(pos.z),
            )
        });

        let riding = entity.has_vehicle();
        // Java sends the rider's look before its vehicle proposal. Only the driver
        // correction is needed while this mount is frozen.
        if self.is_movement_locked() && !(riding && self.client.java().is_some()) {
            if riding && self.client.bedrock().is_some() {
                // A rider follows its mount. A player teleport would wait for a
                // position acknowledgement that mounted input may never supply.
                return ClientMoveOutcome::Ignored;
            }
            self.apply_and_broadcast_look(requested);
            self.reject_client_move();
            return ClientMoveOutcome::Rejected;
        }

        if riding {
            // Vanilla passenger: rotation only, keep the vehicle's position.
            entity.on_ground.store(false, Ordering::Relaxed);
            entity.horizontal_collision.store(false, Ordering::Relaxed);
            let world = self.world();
            let revision = entity.riding_revision();
            self.apply_and_broadcast_look(requested);
            // The mount supplies the position. A passenger look packet still
            // moves the player's chunk view, including non-controlling seats.
            if entity.riding_revision() == revision
                && Arc::ptr_eq(&world, &self.world())
                && let Some(player) = world.get_player_by_uuid(self.gameprofile.id)
                && std::ptr::eq(player.as_ref(), self)
            {
                if self.client.java().is_none() {
                    entity.movement.store(Vector3::default());
                }
                chunker::update_position(&player);
            }
            return ClientMoveOutcome::Applied;
        }

        if self.sleeping_since.load().is_some()
            && let Some(pos) = target
            && (pos - last_pos).length_squared() > 1.0
        {
            self.reject_client_move();
            return ClientMoveOutcome::Rejected;
        }

        if let Some(pos) = target
            && pos != last_pos
            && server.plugin_manager.has_handlers::<PlayerMoveEvent>()
        {
            let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
                return ClientMoveOutcome::Ignored;
            };
            let mut cancelled = false;
            send_cancellable_blocking! {{
                server;
                PlayerMoveEvent::new(player, last_pos, pos);
                'after: {
                    target = Some(event.to);
                }
                'cancelled: {
                    cancelled = true;
                }
            }}
            if cancelled {
                self.reject_client_move();
                return ClientMoveOutcome::Rejected;
            }
        }

        let pos = target.unwrap_or(last_pos);
        let was_on_ground = entity.on_ground.load(Ordering::Relaxed);
        entity.set_pos(pos);

        let delta = Vector3::new(pos.x - last_pos.x, pos.y - last_pos.y, pos.z - last_pos.z);
        let distance = last_pos.squared_distance_to_vec(&pos).sqrt();
        let cm = (distance * 100.0) as i32;
        if cm > 0 {
            let stat = self.get_movement_statistic();
            self.increment_stat(StatisticCategory::Custom, stat as i32, cm);
        }

        // Vanilla `onGround && !isOnGround && movedUpwards` -> `jumpFromGround`
        if was_on_ground && !requested.on_ground && delta.y > 0.0 {
            self.jump();
        }

        entity
            .on_ground
            .store(requested.on_ground, Ordering::Relaxed);
        entity
            .horizontal_collision
            .store(requested.horizontal_collision, Ordering::Relaxed);
        if requested.on_ground && entity.is_fall_flying() && self.glide_stop_allowed() {
            entity.set_fall_flying(false);
        }

        if let ClientPlatform::Java(client) = self.client.as_ref() {
            let allow_flight = server
                .management_hub
                .settings
                .allow_flight
                .load(Ordering::Relaxed);
            let may_fly = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .allow_flying;
            let floating = !self.is_spectator()
                && !allow_flight
                && !may_fly
                && !self
                    .living_entity
                    .has_effect(&pumpkin_data::effect::StatusEffect::LEVITATION)
                && !entity.is_fall_flying()
                && !self.living_entity.is_auto_spin_attack()
                && self
                    .world()
                    .no_blocks_around(self, entity.bounding_box.load());
            client.client_is_floating.store(floating, Ordering::Relaxed);
        }

        let pos_changed = delta.length_squared() > 0.0;
        let rot_changed = self.apply_look(requested);

        if pos_changed || rot_changed {
            self.broadcast_client_move(
                last_pos,
                pos,
                requested.on_ground,
                pos_changed,
                rot_changed,
            );
        }

        self.do_check_fall_damage(delta, requested.on_ground, requested.horizontal_collision);
        if delta.y > 0.0 {
            self.living_entity.entity.fall_distance.store(0.0);
        }
        if requested.on_ground
            || self.living_entity.has_landed_in_liquid()
            || self.on_climbable()
            || self.is_spectator()
            || entity.is_fall_flying()
            || self.living_entity.is_auto_spin_attack()
        {
            self.living_entity.try_reset_current_impulse_context();
        }

        if pos_changed && let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
            chunker::update_position(&player);
        }
        if delta.length_squared() > 1.0E-5 {
            self.update_last_action_time();
            self.check_location_enchantments(pos, requested.on_ground);
        }
        entity.emit_client_movement(self, delta);
        self.progress_motion(delta);

        ClientMoveOutcome::Applied
    }

    /// Vanilla `ServerPlayer.move` for the movers the client runs too: a moving block or a
    /// shulker pushed this player. The server copy moves and watchers see it, so the next client
    /// move continues from here. Java clients run the same move themselves; Bedrock clients get
    /// no moving blocks, so they get a piston push as motion.
    pub fn apply_pushed_move(&self, mover: MoverType, movement: Vector3<f64>) {
        let entity = self.get_entity();
        if entity.has_vehicle() || self.is_spectator() {
            return;
        }
        let movement = if mover == MoverType::Piston {
            entity.limit_piston_movement(movement)
        } else {
            movement
        };
        if movement == Vector3::default() {
            return;
        }
        // Keeps the client's ground and support on a sideways push, which honey drags need.
        let movement = entity.adjust_movement_for_collisions(movement, self);
        let last_pos = entity.pos.load();
        let pos = last_pos + movement;
        entity.set_pos(pos);
        self.broadcast_client_move(
            last_pos,
            pos,
            entity.on_ground.load(Ordering::Relaxed),
            true,
            false,
        );
        // The client's next move can repeat this position, which skips the update there.
        if let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
            chunker::update_position(&player);
        }
        // TODO: The client keeps this displacement as velocity and slides on with friction.
        // It needs a correction that moves the player once, like `CCorrectPlayerMovePrediction`.
        if mover == MoverType::Piston && self.client.bedrock().is_some() {
            entity
                .push_impulse
                .store(entity.push_impulse.load() + movement);
        }
    }

    /// A moving slime block launched this player along `direction`. Java clients launch
    /// themselves, Bedrock clients get the velocity vanilla's client would set.
    pub fn apply_piston_launch(&self, direction: BlockDirection) {
        let Some(client) = self.client.bedrock() else {
            return;
        };
        if self.get_entity().has_vehicle() || self.is_spectator() {
            return;
        }
        let velocity = PistonBlockEntity::launched_velocity(client.client_delta.load(), direction);
        if let Some(velocity) = self.fire_velocity_event(velocity) {
            self.send_own_velocity(velocity);
        }
    }

    fn look_changed(&self, requested: ClientMove) -> bool {
        let entity = self.get_entity();
        requested
            .yaw
            .is_some_and(|yaw| (wrap_degrees(yaw) % 360.0 - entity.yaw.load()).abs() > f32::EPSILON)
            || requested.pitch.is_some_and(|pitch| {
                (wrap_degrees(pitch).clamp(-90.0, 90.0) - entity.pitch.load()).abs() > f32::EPSILON
            })
            || requested.head_yaw.is_some_and(|head_yaw| {
                (wrap_degrees(head_yaw) % 360.0 - entity.head_yaw.load()).abs() > f32::EPSILON
            })
    }

    /// Look without position: teleport pending, movement locked or riding.
    pub(super) fn apply_and_broadcast_look(&self, requested: ClientMove) {
        if self.apply_look(requested) {
            self.broadcast_look();
        }
    }

    pub(super) fn publish_forced_rotation(&self) {
        use pumpkin_protocol::{codec::var_ulong::VarULong, packet::Packet, serial::PacketRead};

        let entity = self.get_entity();
        let world = self.world();
        let revision = entity.riding_revision();
        let generation = self.teleport_id_count.load(Ordering::Acquire);
        let on_ground = entity.on_ground.load(Ordering::Relaxed);
        let tick = self
            .client
            .bedrock()
            .map_or(0, |client| client.input_tick.load(Ordering::Relaxed));
        let mut packet = self.bedrock_move_packet(CMovePlayer::MODE_ROTATION, on_ground, tick);
        if let Some(vehicle) = entity.get_vehicle() {
            packet.riding_runtime_id = VarULong(vehicle.get_entity().entity_id as u64);
        }
        let current = || {
            entity.riding_revision() == revision
                && self.teleport_id_count.load(Ordering::Acquire) == generation
                && Arc::ptr_eq(&world, &self.world())
                && entity.yaw.load() == packet.yaw
                && entity.pitch.load() == packet.pitch
                && entity.head_yaw.load() == packet.head_yaw
        };
        let tracked = world.entity_tracker.get_tracked_entity(entity.entity_id);
        if let Some(tracked) = &tracked {
            tracked.send_to_java_observers(&CUpdateEntityRot::new(
                entity.entity_id.into(),
                Self::packed_rot(packet.yaw),
                Self::packed_rot(packet.pitch),
                on_ground,
            ));
            tracked.send_to_java_observers(&CHeadRot::new(
                entity.entity_id.into(),
                Self::packed_rot(packet.head_yaw),
            ));
        }
        // A synchronous packet listener can rotate again or replace the ride.
        // Validate after translation for the rider and each existing observer.
        let send = |client: &crate::net::bedrock::BedrockClient, session| {
            if let Ok(data) = client.serialize_packet(&packet) {
                client.try_enqueue_packet_data_if(
                    data,
                    CMovePlayer::PACKET_ID,
                    |mut payload| {
                        VarULong::read(&mut payload)
                            .is_ok_and(|id| id.0 == packet.player_runtime_id.0)
                    },
                    || {
                        if !current() {
                            return None;
                        }
                        match session {
                            Some(session) => {
                                tracked.as_ref()?.lock_pairing_session(session).map(Some)
                            }
                            None => Some(None),
                        }
                    },
                );
            }
        };
        if let Some(client) = self.client.bedrock() {
            send(client, None);
        }
        if let Some(tracked) = &tracked {
            for (viewer, session) in tracked.bedrock_viewer_sessions() {
                if viewer.entity_id() != entity.entity_id
                    && let Some(client) = viewer.client.bedrock()
                {
                    send(client, Some(session));
                }
            }
        }
    }

    pub(crate) fn broadcast_look(&self) {
        let entity = self.get_entity();
        let pos = entity.pos.load();
        let on_ground = entity.on_ground.load(Ordering::Relaxed);
        self.broadcast_client_move(pos, pos, on_ground, false, true);
    }

    pub(crate) fn apply_look(&self, requested: ClientMove) -> bool {
        let changed = self.look_changed(requested);
        let entity = self.get_entity();
        match (requested.yaw, requested.pitch) {
            (Some(yaw), Some(pitch)) => {
                entity.set_rotation(wrap_degrees(yaw) % 360.0, wrap_degrees(pitch));
            }
            (Some(yaw), None) => {
                entity.set_rotation(wrap_degrees(yaw) % 360.0, entity.pitch.load());
            }
            (None, Some(pitch)) => {
                entity.set_rotation(entity.yaw.load(), wrap_degrees(pitch));
            }
            (None, None) => {}
        }
        if let Some(head_yaw) = requested.head_yaw {
            entity.head_yaw.store(wrap_degrees(head_yaw) % 360.0);
        }
        changed
    }

    fn kick_invalid_movement(&self) {
        self.client.try_kick(
            DisconnectReason::Kicked,
            &TextComponent::translate_cross(
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                translation::java::MULTIPLAYER_DISCONNECT_INVALID_PLAYER_MOVEMENT,
                [],
            ),
        );
    }

    fn broadcast_client_move(
        &self,
        last_pos: Vector3<f64>,
        pos: Vector3<f64>,
        on_ground: bool,
        pos_changed: bool,
        rot_changed: bool,
    ) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let entity_id = entity.entity_id;
        let yaw = Self::packed_rot(entity.yaw.load());
        let pitch = Self::packed_rot(entity.pitch.load());
        let head = Self::packed_rot(entity.head_yaw.load());
        let delta = pos - last_pos;

        if pos_changed && delta.length_squared() >= 64.0 {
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
                &self.bedrock_move_packet(CMovePlayer::MODE_TELEPORT, on_ground, 0),
            );
            // Bedrock ignores head yaw on teleport -> a normal move re-asserts it
            world.send_to_tracking_players_bedrock(
                entity,
                &self.bedrock_move_packet(CMovePlayer::MODE_NORMAL, on_ground, 0),
            );
        } else if pos_changed && rot_changed {
            world.send_to_tracking_players_editioned(
                entity,
                &CUpdateEntityPosRot::new(
                    entity_id.into(),
                    packed_delta(last_pos, pos),
                    yaw,
                    pitch,
                    on_ground,
                ),
                &self.bedrock_move_packet(CMovePlayer::MODE_NORMAL, on_ground, 0),
            );
        } else if pos_changed {
            world.send_to_tracking_players_editioned(
                entity,
                &CUpdateEntityPos::new(entity_id.into(), packed_delta(last_pos, pos), on_ground),
                &self.bedrock_move_packet(CMovePlayer::MODE_NORMAL, on_ground, 0),
            );
        } else if rot_changed {
            world.send_to_tracking_players_editioned(
                entity,
                &CUpdateEntityRot::new(entity_id.into(), yaw, pitch, on_ground),
                &self.bedrock_move_packet(CMovePlayer::MODE_NORMAL, on_ground, 0),
            );
        }

        if rot_changed {
            world.send_to_tracking_players(entity, &CHeadRot::new(entity_id.into(), head));
        }
    }
}

fn packed_delta(last_pos: Vector3<f64>, pos: Vector3<f64>) -> Vector3<i16> {
    Vector3::new(
        pos.x.mul_add(4096.0, -(last_pos.x * 4096.0)) as i16,
        pos.y.mul_add(4096.0, -(last_pos.y * 4096.0)) as i16,
        pos.z.mul_add(4096.0, -(last_pos.z * 4096.0)) as i16,
    )
}

fn dismount_if_riding(entity: &crate::entity::Entity) {
    if let Some(vehicle) = entity.get_vehicle() {
        vehicle.get_entity().remove_passenger(entity.entity_id);
    }
}
