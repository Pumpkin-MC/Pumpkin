#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::entity::EntityPose;
use pumpkin_protocol::bedrock::server::player_auth_input::{InputMode, InteractionModel};
use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::player::ClientMove;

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
        if self.await_teleport(player, &packet) {
            // Stale poses before a respawn teleport must not count as client motion.
            player.get_entity().movement.store(Vector3::default());
            return;
        }
        if !player.has_client_loaded() {
            return;
        }

        let entity = player.get_entity();
        let flags = &packet.input_data;
        // Like Geyser: the motion this tick started with was downward. Landing can already
        // have cleared the end delta (gliding into the ground).
        let on_ground = flags.get(InputData::VerticalCollision as usize)
            && self.client_delta.load().y < 0.0
            && !entity.has_vehicle();
        let horizontal_collision = flags.get(InputData::HorizontalCollision as usize);

        self.store_input_state(&packet);

        let sneaking = sneaking_from_auth(player, flags);
        let was_sneaking = entity.is_sneaking();
        player.apply_client_input(server, java_input_from_auth(&packet, sneaking));
        if entity.is_sneaking() != was_sneaking {
            player.update_bedrock_shield_sneaking();
        }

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

        let new_pos = player.feet_from_bedrock_pos(packet.position.to_f64());
        player.apply_client_move(
            server,
            ClientMove {
                position: Some(new_pos),
                yaw: Some(packet.yaw),
                pitch: Some(packet.pitch),
                head_yaw: Some(packet.head_yaw),
                on_ground,
                horizontal_collision,
            },
        );

        if let Some(vehicle) = entity.get_vehicle() {
            vehicle.set_paddle_state(
                flags.get(InputData::PaddlingLeft as usize),
                flags.get(InputData::PaddlingRight as usize),
            );
        }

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

    /// Client state at this input, which push motions build on.
    fn store_input_state(&self, packet: &SPlayerAuthInput) {
        self.input_tick.store(packet.tick.0, Ordering::Relaxed);
        // Client predicted end-of-tick velocity. Knockback is an absolute `SetActorMotion`.
        // later entity pushes layer on this delta once that motion is no longer in flight.
        self.client_delta.store(packet.delta.to_f64());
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
        let Some((_, target)) = *awaiting else {
            return false;
        };
        // Mojang: the client reports `HandledTeleport` once it applied a teleport `MovePlayer`.
        // The flag has no id, so the position tells an older teleport from this one.
        // Compared as the f32 that was sent, a f64 target can sit between two f32 values.
        let target = target
            .add_raw(0.0, player.bedrock_y_offset(), 0.0)
            .to_f32_lossy();
        let position = packet.position;
        // A held teleport is not sent yet, so this can only be a late one for an older teleport.
        if player.bedrock_teleport_held_since.load().is_none()
            && packet.input_data.get(InputData::HandledTeleport as usize)
            && (position.x - target.x).abs() < TELEPORT_ERROR
            && (position.y - target.y).abs() < TELEPORT_ERROR
            && (position.z - target.z).abs() < TELEPORT_ERROR
        {
            *awaiting = None;
            // Under the lock, so a transfer that takes it next keeps its own protection.
            player.is_changing_dimension.store(false, Ordering::Relaxed);
            drop(awaiting);
            // Bedrock sends no `PlayerLoaded` after a respawn, reaching the spawn stands in
            player.set_client_loaded(true);
            // Vanilla `handleAcceptTeleportPacket` -> `getChunkSource().move(player)`
            chunker::update_position(player);
        } else if self
            .teleport_unconfirmed_inputs
            .fetch_add(1, Ordering::Relaxed)
            + 1
            >= RESEND_INPUTS
        {
            drop(awaiting);
            player.send_bedrock_teleport(self);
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

fn analog_move(analog: Vector2<f32>) -> (bool, bool, bool, bool) {
    (
        analog.y > 0.0,
        analog.y < 0.0,
        analog.x > 0.0,
        analog.x < 0.0,
    )
}
