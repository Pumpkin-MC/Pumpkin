use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard, Weak};

use crate::block::entities::piston::PistonBlockEntity;
use pumpkin_data::BlockDirection;
use pumpkin_data::translation;
use pumpkin_protocol::bedrock::client::CMovePlayer;
use pumpkin_protocol::java::client::play::{
    CHeadRot, CPlayerPosition, CSetCamera, CUpdateEntityPos, CUpdateEntityPosRot, CUpdateEntityRot,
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
use crate::world::entity_tracker::packed_delta;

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
    pub(crate) const fn clamp_horizontal(pos: f64) -> f64 {
        pos.clamp(-3.0E7, 3.0E7)
    }

    pub(crate) const fn clamp_vertical(pos: f64) -> f64 {
        pos.clamp(-2.0E7, 2.0E7)
    }

    pub(crate) const fn clamp_client_position(pos: Vector3<f64>) -> Vector3<f64> {
        Vector3::new(
            Self::clamp_horizontal(pos.x),
            Self::clamp_vertical(pos.y),
            Self::clamp_horizontal(pos.z),
        )
    }

    fn packed_rot(degrees: f32) -> u8 {
        (degrees * 256.0 / 360.0).rem_euclid(256.0) as u8
    }

    pub(crate) fn accepts_mount_input(&self, client_tick: u64) -> bool {
        self.bedrock_mount_input.load().1.is_none_or(|frame| {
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
            let (generation, previous) = self.bedrock_mount_input.load();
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
            (generation, frame, previous)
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
        if let Some((generation, mut frame, previous)) = mount_input
            && let Err(actual) = self.bedrock_mount_input.compare_exchange(
                (generation, previous),
                (generation, (!self.is_movement_locked()).then_some(frame)),
            )
        {
            // Travel can consume the previous release during PlayerInputEvent.
            // Accept only that change and never replay the consumed release.
            let Some(mut consumed) = previous else {
                return;
            };
            let Some(release) = consumed.released_jump.take() else {
                return;
            };
            if actual != (generation, Some(consumed)) || !current() {
                return;
            }
            // The new release can have the same strength as the consumed one.
            if frame.released_jump == Some(release) {
                frame.released_jump = None;
            }
            if self
                .bedrock_mount_input
                .compare_exchange(
                    actual,
                    (generation, (!self.is_movement_locked()).then_some(frame)),
                )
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
                        entity.stop_riding();
                    }
                }
            }}
        } else if sneak && self.client.bedrock().is_some() {
            entity.stop_riding();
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
        self.send_position_correction();
    }

    pub(super) fn send_position_correction(&self) {
        let entity = self.get_entity();
        self.correct_position_if_current(
            self.teleport_id_count.load(Ordering::Acquire),
            entity.riding_revision(),
            None,
        );
    }

    // The caller holds awaiting_teleport throughout the commit.
    fn lock_move_attachment(
        &self,
        generation: i32,
        revision: u64,
    ) -> Option<MutexGuard<'_, Option<Weak<dyn EntityBase>>>> {
        let entity = self.get_entity();
        let vehicle = entity
            .vehicle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.teleport_id_count.load(Ordering::Acquire) != generation
            || entity.riding_revision() != revision
        {
            return None;
        }
        Some(vehicle)
    }

    fn correct_position_if_current(
        &self,
        generation: i32,
        revision: u64,
        previous: Option<Vector3<f64>>,
    ) -> ClientMoveOutcome {
        self.correct_move(generation, revision, previous, false)
    }

    fn correct_move(
        &self,
        generation: i32,
        revision: u64,
        previous: Option<Vector3<f64>>,
        pending_turn: bool,
    ) -> ClientMoveOutcome {
        let entity = self.get_entity();
        let mut awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(vehicle) = self.lock_move_attachment(generation, revision) else {
            return ClientMoveOutcome::Ignored;
        };
        // A cancelled move may have repositioned the player without teleporting.
        let position = entity.pos.load();
        let teleport_id = self.start_teleport_locked(&mut awaiting, position);
        let (yaw, pitch) = self.position_look();
        if self.needs_legacy_rotation() {
            self.pending_legacy_look.store((Some(yaw), Some(pitch)));
        }
        drop(vehicle);
        if let ClientPlatform::Bedrock(client) = self.client.as_ref() {
            drop(awaiting);
            self.send_requested_bedrock_teleport(
                client,
                teleport_id,
                position,
                revision,
                super::TeleportObservers::Correction(previous.unwrap_or(position)),
                pending_turn,
            );
        } else {
            let world = self.world();
            // Publish the destination an ordinary confirmation will restore
            // before the rider's writer can run a position listener.
            let moved = previous.filter(|old| *old != position && !entity.is_removed());
            if moved.is_some() {
                self.sync_position_to_trackers_at(
                    position,
                    entity.on_ground.load(Ordering::Relaxed),
                );
            }
            drop(awaiting);
            if self.client.java().is_some() {
                self.send_teleport_packet(&CPlayerPosition::new(
                    teleport_id.into(),
                    position,
                    Vector3::new(0.0, 0.0, 0.0),
                    yaw,
                    pitch,
                    Vec::new(),
                ));
            }
            if !entity.is_removed() && Arc::ptr_eq(&world, &entity.world.load()) {
                let live = entity.pos.load();
                let current = self.teleport_id_count.load(Ordering::Acquire) == teleport_id
                    && entity.riding_revision() == revision;
                if let Some(old) = moved
                    && current
                    && live == position
                {
                    self.finish_absolute_move(old, false);
                } else if pending_turn {
                    // A replacement can retire the correction before confirmation.
                    // Publish the live look now, just as for a pending look packet.
                    self.finish_absolute_move(live, false);
                }
            }
        }
        ClientMoveOutcome::Rejected
    }

    pub(crate) fn finish_absolute_move(&self, previous: Vector3<f64>, rot_changed: bool) {
        let entity = self.get_entity();
        // Before 26.4 the absolute position does not include head yaw.
        if rot_changed {
            self.world().send_to_tracking_players(
                entity,
                &CHeadRot::new(
                    entity.entity_id.into(),
                    Self::packed_rot(entity.head_yaw.load()),
                ),
            );
        }
        self.send_absolute_move_to_observers(
            &self.world(),
            self.teleport_id_count.load(Ordering::Acquire),
            entity.riding_revision(),
            previous,
            false,
        );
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

        // Vanilla `handleMovePlayer` ignores moves while `wonGame`.
        if self.is_out_of_level() {
            return ClientMoveOutcome::Ignored;
        }

        // A teleport issued after the waiter check must supersede this move,
        // even if its position is unchanged or the client confirms it immediately.
        let entity = self.get_entity();
        let generation = self.teleport_id_count.load(Ordering::Acquire);
        let revision = entity.riding_revision();
        // Vanilla `absSnapRotationTo` while awaiting a teleport: look only.
        if self.is_awaiting_teleport() {
            self.apply_and_broadcast_look(requested);
            return ClientMoveOutcome::Ignored;
        }

        let last_pos = entity.pos.load();
        let mut target = requested.position.map(Self::clamp_client_position);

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
            return self.correct_position_if_current(generation, revision, Some(last_pos));
        }

        if riding {
            // Vanilla passenger: rotation only, keep the vehicle's position.
            entity.on_ground.store(false, Ordering::Relaxed);
            entity.horizontal_collision.store(false, Ordering::Relaxed);
            let world = self.world();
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
            return self.correct_position_if_current(generation, revision, Some(last_pos));
        }

        let observed = if let Some(pos) = target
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
            // A plugin can redirect a move after we locked the packet's destination.
            // Replaying the packet would fire the move event twice.
            if target != Some(pos)
                && let Some(destination) = target
                && !self.world().permits_plugin_teleport(destination)
            {
                cancelled = true;
            }
            if cancelled {
                return self.correct_position_if_current(generation, revision, Some(last_pos));
            }
            true
        } else {
            false
        };

        let pos = target.unwrap_or(last_pos);
        let was_on_ground = entity.on_ground.load(Ordering::Relaxed);
        let awaiting = self
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(vehicle) = self.lock_move_attachment(generation, revision) else {
            return ClientMoveOutcome::Ignored;
        };
        let relocated = entity.pos.load() != last_pos;
        if relocated && !observed {
            let look_only = self.apply_look(requested);
            drop(vehicle);
            drop(awaiting);
            if look_only {
                self.broadcast_look();
            }
            return ClientMoveOutcome::Ignored;
        }
        entity.set_pos(pos);
        let rot_changed = self.apply_look(requested);
        drop(vehicle);
        // Pairing reads the live spawn position under the same waiter. Queue
        // the delta before a new viewer or a callback can observe this step.
        let pos_changed = pos != last_pos;
        let publish = relocated || pos_changed || rot_changed;
        if publish {
            self.broadcast_java_move(last_pos, pos, requested.on_ground, relocated, rot_changed);
        }
        drop(awaiting);

        // A statistic, exhaustion or glide listener can complete an entire ride
        // before returning. Its exit already established a new observer baseline.
        let current = || {
            self.teleport_id_count.load(Ordering::Acquire) == generation
                && entity.riding_revision() == revision
                && entity.pos.load() == pos
        };
        let superseded = || {
            let outcome = self.correct_move(generation, revision, Some(pos), rot_changed);
            // A mount or teleport can supersede the committed step before
            // Bedrock sees its turn. Repeating that look won't send it again.
            if rot_changed && outcome == ClientMoveOutcome::Ignored && !entity.is_removed() {
                self.finish_absolute_move(entity.pos.load(), false);
            }
            outcome
        };
        let delta = Vector3::new(pos.x - last_pos.x, pos.y - last_pos.y, pos.z - last_pos.z);
        let distance = last_pos.squared_distance_to_vec(&pos).sqrt();
        let cm = (distance * 100.0) as i32;
        if cm > 0 {
            let stat = self.get_movement_statistic();
            self.increment_stat(StatisticCategory::Custom, stat as i32, cm);
            if !current() {
                return superseded();
            }
        }

        // Vanilla `onGround && !isOnGround && movedUpwards` -> `jumpFromGround`
        if was_on_ground && !requested.on_ground && delta.y > 0.0 {
            self.jump();
            if !current() {
                return superseded();
            }
        }

        entity
            .on_ground
            .store(requested.on_ground, Ordering::Relaxed);
        entity
            .horizontal_collision
            .store(requested.horizontal_collision, Ordering::Relaxed);
        if requested.on_ground && entity.is_fall_flying() {
            let stop = self.glide_stop_allowed();
            if !current() {
                return superseded();
            }
            if stop {
                entity.set_fall_flying(false);
            }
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

        if !current() {
            return superseded();
        }
        if publish {
            self.finish_absolute_move(last_pos, false);
        }

        if !current() {
            return self.correct_position_if_current(generation, revision, Some(pos));
        }
        self.do_check_fall_damage(delta, requested.on_ground, requested.horizontal_collision);
        if !current() {
            return self.correct_position_if_current(generation, revision, Some(pos));
        }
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
        }
        if current() {
            entity.emit_client_movement(self, delta);
        }
        if current() {
            self.progress_motion(delta);
        }
        if current() {
            ClientMoveOutcome::Applied
        } else {
            self.correct_position_if_current(generation, revision, Some(pos))
        }
    }

    /// Vanilla `ServerPlayer.move` for the movers the client runs too: a moving block or a
    /// shulker pushed this player. The server copy moves and watchers see it, so the next client
    /// move continues from here. Java clients run the same move themselves; Bedrock clients get
    /// no moving blocks, so they get a piston push as motion.
    pub fn apply_pushed_move(&self, mover: MoverType, movement: Vector3<f64>) {
        let entity = self.get_entity();
        let generation = self.teleport_id_count.load(Ordering::Acquire);
        let revision = entity.riding_revision();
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
        let last_pos = loop {
            let last_pos = entity.pos.load();
            let collision = entity.project_movement(movement, self);
            let pos = last_pos + collision.movement;
            let awaiting = self
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(vehicle) = self.lock_move_attachment(generation, revision) else {
                return;
            };
            // Java confirmation would undo this push after observers saw it.
            if awaiting.is_some() && self.client.java().is_some() {
                return;
            }
            if entity.pos.load() != last_pos {
                // Another pusher moved us. Reproject without charging the piston limit twice.
                continue;
            }
            entity.apply_collision(movement, &collision, false);
            entity.set_pos(pos);
            // TODO: Bedrock treats the displacement as velocity and slides on with friction.
            if mover == MoverType::Piston && self.client.bedrock().is_some() {
                entity
                    .push_impulse
                    .store(entity.push_impulse.load() + collision.movement);
            }
            drop(vehicle);
            // A rejected teleport must not publish this position before its delta.
            self.broadcast_java_move(
                last_pos,
                pos,
                entity.on_ground.load(Ordering::Relaxed),
                false,
                false,
            );
            break last_pos;
        };
        self.finish_absolute_move(last_pos, false);
        // The client's next move can repeat this position, which skips the update there.
        if let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
            chunker::update_position(&player);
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
        // A legacy rotation reserves a new teleport ID. If it supersedes a
        // detached exit, the replacement must carry the position as well.
        let mode = if !entity.has_vehicle() && self.needs_legacy_rotation() {
            CMovePlayer::MODE_NORMAL
        } else {
            CMovePlayer::MODE_ROTATION
        };
        let mut packet = self.bedrock_move_packet(mode, on_ground, tick);
        if let Some(vehicle) = entity.get_vehicle() {
            packet.riding_runtime_id = VarULong(vehicle.get_entity().entity_id as u64);
        }
        let current = || {
            entity.riding_revision() == revision
                && self.teleport_id_count.load(Ordering::Acquire) == generation
                && Arc::ptr_eq(&world, &self.world())
                && (mode == CMovePlayer::MODE_ROTATION
                    || self.bedrock_pos().to_f32_lossy() == packet.position)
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
        self.broadcast_java_move(pos, pos, on_ground, false, true);
        self.finish_absolute_move(pos, false);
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

    fn broadcast_java_move(
        &self,
        last_pos: Vector3<f64>,
        pos: Vector3<f64>,
        on_ground: bool,
        force_absolute: bool,
        rot_changed: bool,
    ) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let entity_id = entity.entity_id;
        let yaw = Self::packed_rot(entity.yaw.load());
        let pitch = Self::packed_rot(entity.pitch.load());
        let head = Self::packed_rot(entity.head_yaw.load());
        let delta = packed_delta(last_pos, pos);
        let Some(tracked) = world.entity_tracker.get_tracked_entity(entity_id) else {
            return;
        };
        let rotation = rot_changed.then(|| CHeadRot::new(entity_id.into(), head));
        if force_absolute || (pos != last_pos && delta.is_none()) {
            self.sync_position_to_trackers_at(pos, on_ground);
            if let Some(packet) = rotation {
                world.send_to_tracking_players(entity, &packet);
            }
        } else if let Some(delta) = delta.filter(|_| pos != last_pos) {
            if rot_changed {
                tracked.send_player_move(
                    &world,
                    &CUpdateEntityPosRot::new(entity_id.into(), delta, yaw, pitch, on_ground),
                    rotation.as_ref(),
                );
            } else {
                tracked.send_player_move(
                    &world,
                    &CUpdateEntityPos::new(entity_id.into(), delta, on_ground),
                    None,
                );
            }
        } else if rot_changed {
            tracked.send_player_move(
                &world,
                &CUpdateEntityRot::new(entity_id.into(), yaw, pitch, on_ground),
                rotation.as_ref(),
            );
        }
    }
}
