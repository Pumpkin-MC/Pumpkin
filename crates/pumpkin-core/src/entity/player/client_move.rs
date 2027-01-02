use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::entities::piston::PistonBlockEntity;
use pumpkin_data::BlockDirection;
use pumpkin_data::translation;
use pumpkin_protocol::java::client::play::{
    CEntityPositionSync, CHeadRot, CPlayerPosition, CSetCamera,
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

    pub(super) fn packed_rot(degrees: f32) -> u8 {
        (degrees * 256.0 / 360.0).rem_euclid(256.0) as u8
    }

    /// Vanilla `ServerGamePacketListenerImpl.handlePlayerInput`
    pub fn apply_client_input(&self, server: &Arc<Server>, input: i8) {
        let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) else {
            return;
        };
        let mut input_event = PlayerInputEvent::new(player.clone(), format!("{input:b}"));
        input_event = server.plugin_manager.fire_blocking(server, input_event);
        if input_event.cancelled {
            return;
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

        let entity = self.get_entity();
        if entity.is_sneaking() != sneak {
            send_cancellable_blocking! {{
                server;
                PlayerToggleSneakEvent::new(player, sneak);
                'after: {
                    entity.set_sneaking(event.is_sneaking);
                    if event.is_sneaking {
                        dismount_if_riding(entity);
                    }
                }
            }}
        } else if sneak {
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
        self.send_position_correction();
    }

    pub(super) fn send_position_correction(&self) {
        let entity = self.get_entity();
        let position = entity.pos.load();
        let teleport_id = self.start_teleport(position);
        match self.client.as_ref() {
            ClientPlatform::Java(_) => {
                self.send_teleport_packet(&CPlayerPosition::new(
                    teleport_id.into(),
                    position,
                    Vector3::new(0.0, 0.0, 0.0),
                    entity.yaw.load(),
                    entity.pitch.load(),
                    Vec::new(),
                ));
            }
            ClientPlatform::Bedrock(client) => {
                self.send_bedrock_teleport(client);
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

        // Vanilla `handleMovePlayer` ignores moves while `wonGame`.
        if self.is_out_of_level() {
            return ClientMoveOutcome::Ignored;
        }

        // Vanilla `absSnapRotationTo` while awaiting a teleport: look only.
        if self.is_awaiting_teleport() {
            self.apply_and_broadcast_look(requested);
            return ClientMoveOutcome::Ignored;
        }

        let entity = self.get_entity();
        let last_pos = entity.pos.load();
        let mut target = requested.position.map(Self::clamp_client_position);

        if self.is_movement_locked.load(Ordering::Relaxed) {
            self.apply_and_broadcast_look(requested);
            self.reject_client_move();
            return ClientMoveOutcome::Rejected;
        }

        if entity.has_vehicle() {
            // Vanilla passenger: rotation only, keep the vehicle's position.
            entity.on_ground.store(false, Ordering::Relaxed);
            entity.horizontal_collision.store(false, Ordering::Relaxed);
            self.apply_and_broadcast_look(requested);
            entity.movement.store(Vector3::default());
            // Vanilla `handlePlayerPositionChange` also calls `getChunkSource().move` for a passenger.
            if let Some(player) = self.world().get_player_by_uuid(self.gameprofile.id) {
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
            // A plugin can redirect a move after we locked the packet's destination.
            // Replaying the packet would fire the move event twice.
            if target != Some(pos)
                && let Some(destination) = target
                && !self.world().permits_plugin_teleport(destination)
            {
                cancelled = true;
            }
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
        let rot_changed = self.look_changed(requested);
        self.apply_look(requested);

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
        let rot_changed = self.look_changed(requested);
        self.apply_look(requested);
        if rot_changed {
            let entity = self.get_entity();
            let pos = entity.pos.load();
            let on_ground = entity.on_ground.load(Ordering::Relaxed);
            self.broadcast_client_move(pos, pos, on_ground, false, true);
        }
    }

    fn apply_look(&self, requested: ClientMove) {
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
        let Some(tracked) = world.entity_tracker.get_tracked_entity(entity_id) else {
            return;
        };
        if pos_changed && (pos - last_pos).length_squared() >= 64.0 {
            let head = Self::packed_rot(entity.head_yaw.load());
            let rotation = (rot_changed
                || head != entity.last_sent_head_yaw.load(Ordering::Relaxed))
            .then(|| CHeadRot::new(entity_id.into(), head));
            tracked.sync_sent_player_transform(entity);
            tracked.send_player_move(
                &world,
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
            tracked.send_bedrock_position_sync(self, &world, on_ground);
        } else {
            tracked.mark_player_move_dirty();
        }
    }
}

fn dismount_if_riding(entity: &crate::entity::Entity) {
    if let Some(vehicle) = entity.get_vehicle() {
        vehicle.get_entity().remove_passenger(entity.entity_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::java::client::play::CUpdateEntityPos;
    use pumpkin_protocol::{MultiVersionJavaPacket, java::packet_decoder::TCPNetworkDecoder};
    use tokio::io::BufReader;

    #[tokio::test]
    async fn relative_steps_accumulate_and_an_unrepresentable_positive_delta_resets_the_base()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_protocol::{ServerPacket, java::client::play::CKeepAlive};
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (actor, _peer) = test_support::java_sound_recipient(&server, &world, "Stepper")?;
        let (remote, peer) = test_support::java_sound_recipient(&server, &world, "Observer")?;
        let mut reader = TCPNetworkDecoder::new(BufReader::new(peer));
        let mut start = Vector3::new(-1., 64., 0.);
        actor.get_entity().set_pos(start);
        world
            .entity_tracker
            .add_entity(&(actor.clone() as Arc<dyn EntityBase>), &world);
        let tracked = world
            .entity_tracker
            .get_tracked_entity(actor.entity_id())
            .ok_or("Missing tracker")?;
        tracked.add_pairing(&remote);
        let viewer = remote.client.java().ok_or("Expected Java viewer")?;
        assert!(viewer.try_send_packet(&CKeepAlive::new(1)));
        test_support::read_java_packets_through_marker(&mut reader, CURRENT_MC_VERSION, 1).await?;
        for dx in [1. / 8192., 1. / 8192., 8. - 1. / 16384.] {
            let end = start + Vector3::new(dx, 0., 0.);
            actor.get_entity().set_pos(end);
            actor.broadcast_client_move(start, end, true, true, false);
            tracked.send_pending_player_move(&world);
            start = end;
        }
        assert!(viewer.try_send_packet(&CKeepAlive::new(2)));
        let sent =
            test_support::read_java_packets_through_marker(&mut reader, CURRENT_MC_VERSION, 2)
                .await?;
        // The second half-step is already included in the first rounded delta.
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].id, CUpdateEntityPos::to_id(CURRENT_MC_VERSION));
        let packet = CUpdateEntityPos::read(&mut sent[0].payload.as_ref(), &CURRENT_MC_VERSION)?;
        assert_eq!(packet.delta.x, 1);
        assert_eq!(sent[1].id, CEntityPositionSync::to_id(CURRENT_MC_VERSION));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_large_move_during_backpressure_needs_only_one_absolute_correction()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (actor, _peer) = test_support::java_sound_recipient(&server, &world, "Moving")?;
        let (slow, slow_peer) = test_support::java_sound_recipient(&server, &world, "Slow")?;
        let (fast, fast_peer) = test_support::java_sound_recipient(&server, &world, "Fast")?;
        let mut slow_reader = TCPNetworkDecoder::new(BufReader::new(slow_peer));
        let mut fast_reader = TCPNetworkDecoder::new(BufReader::new(fast_peer));
        world
            .entity_tracker
            .add_entity(&(actor.clone() as Arc<dyn EntityBase>), &world);
        let tracked = world
            .entity_tracker
            .get_tracked_entity(actor.entity_id())
            .ok_or("Missing tracking")?;
        tracked.add_pairing(&slow);
        tracked.add_pairing(&fast);
        let slow = slow.client.java().ok_or("Expected Java viewer")?;
        let fast = fast.client.java().ok_or("Expected Java viewer")?;
        let marker = |key| {
            let packet = pumpkin_protocol::java::client::play::CKeepAlive::new(key);
            assert!(slow.try_send_packet(&packet));
            assert!(fast.try_send_packet(&packet));
        };
        marker(1);
        test_support::read_java_packets_through_marker(&mut slow_reader, CURRENT_MC_VERSION, 1)
            .await?;
        test_support::read_java_packets_through_marker(&mut fast_reader, CURRENT_MC_VERSION, 1)
            .await?;
        actor.get_entity().on_ground.store(true, Ordering::Relaxed);
        slow.pending_bytes.fetch_add(64 * 1024, Ordering::Relaxed);
        let step = |dx| {
            let start = actor.position();
            let end = start + Vector3::new(dx, 0., 0.);
            actor.get_entity().set_pos(end);
            actor.broadcast_client_move(start, end, true, true, false);
            tracked.send_pending_player_move(&world);
        };
        step(1.);
        step(8.);
        step(12.);
        slow.pending_bytes.fetch_sub(64 * 1024, Ordering::Relaxed);
        tracked.flush_player_moves(&world);
        tracked.flush_player_moves(&world);
        step(1.);
        marker(2);
        let slow =
            test_support::read_java_packets_through_marker(&mut slow_reader, CURRENT_MC_VERSION, 2)
                .await?;
        let fast =
            test_support::read_java_packets_through_marker(&mut fast_reader, CURRENT_MC_VERSION, 2)
                .await?;
        let absolute = CEntityPositionSync::to_id(CURRENT_MC_VERSION);
        let relative = CUpdateEntityPos::to_id(CURRENT_MC_VERSION);
        assert_eq!(
            fast.iter().map(|p| p.id).collect::<Vec<_>>(),
            [relative, absolute, absolute, relative]
        );
        assert_eq!(
            slow.iter().map(|p| p.id).collect::<Vec<_>>(),
            [absolute, relative]
        );
        assert_eq!(slow[0].payload, fast[2].payload);
        server.shutdown().await;
        Ok(())
    }
}
