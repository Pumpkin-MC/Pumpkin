#[allow(clippy::wildcard_imports)]
use super::*;
use crate::net::bedrock::TeleportDelivery;
use pumpkin_data::entity::EntityPose;
use pumpkin_protocol::bedrock::server::player_auth_input::{InputMode, InteractionModel};
use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::player::ClientMove;
use crate::entity::vehicle::boat::{AbstractBoat, BedrockPaddleInput};

impl BedrockClient {
    pub fn handle_player_auth_input(
        &self,
        player: &Arc<Player>,
        packet: SPlayerAuthInput,
        server: &Arc<Server>,
    ) {
        if player.living_entity.dead.load(Ordering::Relaxed)
            || player.living_entity.health.load() <= 0.0
            // Like Java moves while the credits roll (`wonGame`).
            || player.is_out_of_level()
        {
            return;
        }
        let entity = player.get_entity();
        if self.await_teleport(player, &packet) {
            // Stale poses before a respawn teleport must not count as client motion.
            entity.movement.store(Vector3::default());
            return;
        }
        if !player.has_client_loaded() {
            return;
        }

        self.apply_auth_input_movement(player, &packet, server);
        self.handle_auth_input_actions(player, packet, server);
    }

    fn apply_auth_input_movement(
        &self,
        player: &Arc<Player>,
        packet: &SPlayerAuthInput,
        server: &Arc<Server>,
    ) {
        let entity = player.get_entity();
        let flags = &packet.input_data;
        let vehicle_prediction = flags.get(InputData::ClientPredictedVehicle as usize);
        let player_position = (!vehicle_prediction).then_some(packet.position);
        let revision = entity.riding_revision();
        let teleport_id = player.teleport_id_count.load(Ordering::Acquire);
        let vehicle = entity.get_vehicle();
        // A stale prediction for a previous mount must not control the current one.
        if vehicle_prediction
            && vehicle.as_ref().is_none_or(|vehicle| {
                packet
                    .vehicle_unique_id
                    .is_none_or(|id| id.0 != i64::from(vehicle.get_entity().entity_id))
            })
        {
            return;
        }
        let boat = vehicle
            .as_ref()
            .and_then(|vehicle| vehicle.cast_any().downcast_ref::<AbstractBoat>());
        let attachment = boat.map(|boat| boat.bedrock_attachment(player));
        if !self.claim_input_tick(player, vehicle.as_deref(), packet.tick.0) {
            return;
        }
        let still_attached = || {
            entity.riding_revision() == revision
                && player.teleport_id_count.load(Ordering::Acquire) == teleport_id
                && self.input_tick.load(Ordering::Acquire) == packet.tick.0
                && attachment.is_none_or(|attachment| {
                    boat.is_some_and(|boat| boat.bedrock_attachment_is_current(player, attachment))
                })
        };

        // Like Geyser: the motion this tick started with was downward. Landing can already
        // have cleared the end delta (gliding into the ground).
        let on_ground = flags.get(InputData::VerticalCollision as usize)
            && self.client_delta.load().y < 0.0
            && !entity.has_vehicle();
        let horizontal_collision = flags.get(InputData::HorizontalCollision as usize);

        if !still_attached() {
            return;
        }
        self.store_input_delta(packet);

        let sneaking = sneaking_from_auth(player, flags);
        let was_sneaking = entity.is_sneaking();
        player.apply_client_input_if(
            server,
            java_input_from_auth(packet, sneaking),
            still_attached,
        );
        if entity.is_sneaking() != was_sneaking {
            player.update_bedrock_shield_sneaking();
        }
        if !still_attached() {
            return;
        }

        Self::apply_auth_pose_actions(player, packet, server, on_ground);

        if !still_attached() {
            return;
        }
        if player.is_movement_locked() && (vehicle_prediction || boat.is_some()) {
            if let (Some(boat), Some(attachment)) = (boat, attachment) {
                boat.discard_bedrock_input(player, attachment);
            }
            return;
        }
        player.apply_client_move(
            server,
            ClientMove {
                position: player_position.map(|pos| player.feet_from_bedrock_pos(pos.to_f64())),
                yaw: Some(packet.yaw),
                pitch: Some(packet.pitch),
                head_yaw: Some(packet.head_yaw),
                on_ground,
                horizontal_collision,
            },
        );

        if let (Some(boat), Some(attachment)) = (boat, attachment)
            && !player.is_movement_locked()
        {
            let predicted_pose = packet
                .vehicle_rotation
                .filter(|rotation| {
                    vehicle_prediction
                        && rotation.x.is_finite()
                        && rotation.y.is_finite()
                        && packet.position.x.is_finite()
                        && packet.position.y.is_finite()
                        && packet.position.z.is_finite()
                })
                .map(|rotation| (packet.position, rotation));
            boat.set_bedrock_paddle_input(
                player,
                attachment,
                packet.tick.0,
                boat_paddle_input(packet),
                predicted_pose,
            );
        }
    }

    fn handle_auth_input_actions(
        &self,
        player: &Arc<Player>,
        packet: SPlayerAuthInput,
        server: &Arc<Server>,
    ) {
        // Inventory moves can ride inside the input packet, like the standalone request
        if let Some(request) = packet.item_stack_request {
            self.handle_item_stack_request(
                player,
                pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest {
                    requests: vec![request],
                },
            );
        }

        if let Some(block_actions) = packet.block_actions {
            for action in &block_actions {
                self.handle_player_block_action(player, server, action);
            }
        }
    }
    fn apply_auth_pose_actions(
        player: &Arc<Player>,
        packet: &SPlayerAuthInput,
        server: &Arc<Server>,
        on_ground: bool,
    ) {
        let entity = player.get_entity();
        let flags = &packet.input_data;
        let started_sprint = flags.get(InputData::StartSprinting as usize);
        let stopped_sprint = flags.get(InputData::StopSprinting as usize);
        if started_sprint && !stopped_sprint {
            player.apply_sprint_input(server, true);
        } else if stopped_sprint && !started_sprint {
            player.apply_sprint_input(server, false);
        }

        if flags.get(InputData::StartSwimming as usize) {
            entity.set_swimming(true);
            player.update_player_pose();
        } else if flags.get(InputData::StopSwimming as usize) {
            entity.set_swimming(false);
            player.update_player_pose();
        }

        if flags.get(InputData::StartCrawling as usize) {
            entity.set_pose(EntityPose::Swimming);
        } else if flags.get(InputData::StopCrawling as usize) {
            player.update_player_pose();
        }

        if flags.get(InputData::StartSpinAttack as usize) {
            entity.set_pose(EntityPose::SpinAttack);
        } else if flags.get(InputData::StopSpinAttack as usize) {
            player.update_player_pose();
        }

        if flags.get(InputData::StartFlying as usize) {
            player.apply_flight_input(server, true);
        } else if flags.get(InputData::StopFlying as usize) {
            player.apply_flight_input(server, false);
        }

        // Bedrock can stop in the same input it started, then it never glided.
        if flags.get(InputData::StartGliding as usize)
            && !flags.get(InputData::StopGliding as usize)
        {
            Self::start_gliding(player, server);
        } else if flags.get(InputData::StopGliding as usize) {
            Self::stop_gliding(player, on_ground);
        }
    }
}

impl BedrockClient {
    /// The Bedrock client glides straight out of creative flight, which vanilla `canGlide`
    /// forbids, so flight ends first and comes back if the glide is refused.
    pub(super) fn start_gliding(player: &Arc<Player>, server: &Arc<Server>) {
        if player.get_entity().is_fall_flying() {
            return;
        }
        let was_flying = player.is_flying();
        let set_flying = |flying: bool| {
            player
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .flying = flying;
        };
        if was_flying {
            set_flying(false);
        }
        if !player.try_to_start_fall_flying(server) {
            if was_flying {
                set_flying(true);
            }
            player.get_entity().stop_fall_flying();
        }
        if was_flying {
            player.send_abilities_update();
        }
    }

    /// Java cannot cancel elytra in mid-air, landing / `canGlide` already stops it.
    /// A rejected stop resends GLIDING true, as `StopGliding` expects an answer either way.
    pub(super) fn stop_gliding(player: &Arc<Player>, on_ground: bool) {
        let entity = player.get_entity();
        if !entity.is_fall_flying() {
            return;
        }
        let stop = (on_ground || !player.can_glide()) && player.glide_stop_allowed();
        entity.set_fall_flying(!stop);
    }

    /// Reject duplicate and out-of-order steering before updating the
    /// client's motion baseline or dispatching input callbacks.
    fn claim_input_tick(
        &self,
        player: &Player,
        vehicle: Option<&dyn crate::entity::EntityBase>,
        tick: u64,
    ) -> bool {
        if vehicle.is_some_and(|vehicle| vehicle.get_mob().is_some()) {
            player.accepts_mount_input(tick)
                && self.input_tick.fetch_max(tick, Ordering::AcqRel) <= tick
        } else if vehicle.is_some_and(|vehicle| vehicle.get_entity().entity_type.boat.is_some()) {
            self.input_tick.fetch_max(tick, Ordering::AcqRel) <= tick
        } else {
            self.input_tick.store(tick, Ordering::Release);
            true
        }
    }

    /// Client state at this input, which push motions build on.
    fn store_input_delta(&self, packet: &SPlayerAuthInput) {
        // Client predicted end-of-tick velocity. Knockback is an absolute `SetActorMotion`.
        // later entity pushes layer on this delta once that motion is no longer in flight.
        self.client_delta.store(
            if packet
                .input_data
                .get(InputData::ClientPredictedVehicle as usize)
            {
                Vector3::default()
            } else {
                packet.delta.to_f64()
            },
        );
    }

    /// Inputs are ignored until the client handled a pending teleport, so stale
    /// positions (e.g. the death spot before a respawn) never count as movement or a fall.
    /// Returns true while still waiting.
    fn await_teleport(&self, player: &Arc<Player>, packet: &SPlayerAuthInput) -> bool {
        const TELEPORT_ERROR: f32 = 0.1;
        const RESEND_INPUTS: u32 = 20;

        let mut awaiting = player
            .awaiting_teleport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((id, _)) = *awaiting else {
            return false;
        };
        // Detachment reserves a waiter before the unlink reaches the client.
        // Neither the previous position nor its resend counter belongs to it.
        let (revision, sent) = match self.teleport_delivery.load() {
            Some((pending, TeleportDelivery::Sent(revision))) if pending == id => (revision, true),
            Some((pending, TeleportDelivery::RetryArrival(revision))) if pending == id => {
                (revision, false)
            }
            _ => return true,
        };
        let current = player.get_entity().riding_revision();
        let ride_changed = current != revision && player.get_entity().has_vehicle();
        // HandledTeleport has no id. Match the f32 position actually queued,
        // including any replacement made by a packet observer.
        let position = packet.position;
        let target = self.teleport_sent_pos.load();
        let arrived = sent
            && packet.input_data.get(InputData::HandledTeleport as usize)
            && (position.x - target.x).abs() < TELEPORT_ERROR
            && (position.y - target.y).abs() < TELEPORT_ERROR
            && (position.z - target.z).abs() < TELEPORT_ERROR;
        if ride_changed || arrived {
            *awaiting = None;
            self.teleport_delivery.store(None);
            // Under the lock, so a transfer that takes it next keeps its own protection.
            player.is_changing_dimension.store(false, Ordering::Relaxed);
            drop(awaiting);
            // Bedrock sends no PlayerLoaded after respawn. A new seat can
            // supersede the destination before the client reaches it.
            player.set_client_loaded(true);
            chunker::update_position(player);
            return !ride_changed;
        } else if self
            .teleport_unconfirmed_inputs
            .fetch_add(1, Ordering::Relaxed)
            + 1
            >= RESEND_INPUTS
        {
            // A transient seat can end without sending a replacement position.
            // Keep filtering stale inputs until the client reaches the target.
            if sent && current != revision {
                self.teleport_delivery
                    .store(Some((id, TeleportDelivery::Sent(current))));
            }
            // Cancellation keeps the last sent target, but still costs one retry.
            self.teleport_unconfirmed_inputs.store(0, Ordering::Relaxed);
            drop(awaiting);
            player.send_pending_bedrock_teleport(self, id, current);
        }
        true
    }
}

fn sneaking_from_auth(
    player: &Player,
    flags: &pumpkin_protocol::codec::bitset::Bitset<66>,
) -> bool {
    if player.is_flying() {
        return flags.get(InputData::Descend as usize) || flags.get(InputData::SneakDown as usize);
    }
    // Stop wins when both edges arrive on the same tick.
    if flags.get(InputData::StopSneaking as usize) {
        false
    } else if flags.get(InputData::StartSneaking as usize) {
        true
    } else {
        player.get_entity().is_sneaking()
    }
}

fn java_input_from_auth(packet: &SPlayerAuthInput, sneaking: bool) -> i8 {
    let flags = &packet.input_data;
    let mouse = packet.input_mode.0 == InputMode::Mouse as u32;
    let classic_touch = packet.input_mode.0 == InputMode::Touch as u32
        && packet.interaction_model.0 == InteractionModel::Classic as i32;
    let (up, down, left, right) = if mouse || classic_touch {
        digital_move(flags, classic_touch)
    } else {
        analog_move(packet.analog_move)
    };

    let mut input = 0i8;
    if up {
        input |= SPlayerInput::FORWARD;
    }
    if down {
        input |= SPlayerInput::BACKWARD;
    }
    if left {
        input |= SPlayerInput::LEFT;
    }
    if right {
        input |= SPlayerInput::RIGHT;
    }
    if flags.get(InputData::JumpCurrentRaw as usize)
        || flags.get(InputData::JumpDown as usize)
        || flags.get(InputData::AutoJumpingInWater as usize)
    {
        input |= SPlayerInput::JUMP;
    }
    if sneaking {
        input |= SPlayerInput::SNEAK;
    }
    if flags.get(InputData::SprintDown as usize) {
        input |= SPlayerInput::SPRINT;
    }
    input
}

fn digital_move(
    flags: &pumpkin_protocol::codec::bitset::Bitset<66>,
    classic_touch: bool,
) -> (bool, bool, bool, bool) {
    let mut up = flags.get(InputData::Up as usize);
    let mut down = flags.get(InputData::Down as usize);
    let mut left = flags.get(InputData::Left as usize);
    let mut right = flags.get(InputData::Right as usize);
    if classic_touch {
        if flags.get(InputData::UpLeft as usize) {
            up = true;
            left = true;
        }
        if flags.get(InputData::UpRight as usize) {
            up = true;
            right = true;
        }
        if flags.get(InputData::DownLeft as usize) {
            down = true;
            left = true;
        }
        if flags.get(InputData::DownRight as usize) {
            down = true;
            right = true;
        }
    }
    (up, down, left, right)
}

fn boat_paddle_input(packet: &SPlayerAuthInput) -> BedrockPaddleInput {
    const FULL_PADDLE_STRENGTH: f32 = 3.0;
    const REVERSE_STRENGTH: f32 = -0.15;

    let flags = &packet.input_data;
    let button = |flag: InputData| f32::from(u8::from(flags.get(flag as usize)));
    let classic_touch = packet.input_mode.0 == InputMode::Touch as u32
        && packet.interaction_model.0 == InteractionModel::Classic as i32;
    if classic_touch {
        return BedrockPaddleInput::ClassicTouch([
            flags.get(InputData::PaddlingLeft as usize),
            flags.get(InputData::PaddlingRight as usize),
        ]);
    }
    let (side, forward) = if packet.input_mode.0 == InputMode::Mouse as u32 {
        (
            button(InputData::Left) - button(InputData::Right),
            button(InputData::Up) - button(InputData::Down),
        )
    } else {
        (packet.move_vec.x, packet.move_vec.y)
    };
    if !side.is_finite() || !forward.is_finite() {
        return BedrockPaddleInput::Analog([0.0; 2]);
    }
    let side = side.clamp(-1.0, 1.0);
    let forward = forward.clamp(-1.0, 1.0);
    let input_length = side.hypot(forward);
    let side = side / input_length.max(1.0);
    let side = if forward < 0.0 { -side } else { side };
    let magnitude = input_length.min(1.0) * FULL_PADDLE_STRENGTH;
    let scale = if forward < 0.0 { REVERSE_STRENGTH } else { 1.0 };
    BedrockPaddleInput::Analog([
        magnitude * (1.0 - side.max(0.0)) * scale,
        magnitude * (1.0 + side.min(0.0)) * scale,
    ])
}

fn analog_move(analog: Vector2<f32>) -> (bool, bool, bool, bool) {
    (
        analog.y > 0.0,
        analog.y < 0.0,
        analog.x > 0.0,
        analog.x < 0.0,
    )
}
