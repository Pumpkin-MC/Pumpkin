mod bedrock_effects;
mod bedrock_paddle_timing;
mod bedrock_rowing;
mod bedrock_surface;
mod physics;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crossbeam::atomic::AtomicCell;

use self::bedrock_paddle_timing::BedrockPaddleTiming;
use self::bedrock_surface::{BedrockBoatSurface, BedrockBoatWave};
use crate::entity::player::Player;
use crate::entity::vehicle::minecart::container::{self, MinecartInventory};
use crate::entity::{
    Entity, EntityBase,
    living::{LivingEntity, is_allowed_by_team_rules},
};
use crate::net::ClientPlatform;
use crate::plugin::api::events::vehicle::vehicle_move::VehicleMoveEvent;
use crate::server::Server;
use crate::world::game_event::GameEventContext;

use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data::boat::{ID_PADDLE_LEFT, ID_PADDLE_RIGHT};
use pumpkin_data::translation;
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::client::CCorrectPlayerMovePrediction;
use pumpkin_protocol::bedrock::client::set_actor_data::{
    MetadataValue, SyncedActorDataList, entity_data_flag, entity_data_key,
};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::codec::var_ulong::VarULong;
use pumpkin_protocol::packet::Packet;
use pumpkin_protocol::serial::PacketRead;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::wrap_degrees;
use pumpkin_util::text::TextComponent;

use crate::entity::vehicle::vehicle::VehicleEntity;

const BEDROCK_BOAT_ORIGIN_Y: f64 = 0.375;
const BEDROCK_PADDLE_IMPULSE: f32 = 0.01375;
pub(crate) const BEDROCK_BOAT_YAW_OFFSET: f32 = 90.0;
const BEDROCK_BOAT_BUOYANCY: &str = concat!(
    r#"{"apply_gravity":true,"base_buoyancy":1.0,"big_wave_probability":0.03,"#,
    r#""big_wave_speed":10.0,"drag_down_on_buoyancy_removed":0.0,"#,
    r#""liquid_blocks":["minecraft:water","minecraft:flowing_water"],"#,
    r#""movement_type":"waves","simulate_waves":true}"#,
);
use physics::BoatStatus;

pub(crate) const PICKUP_RANGE: f64 = 0.2f32 as f64;
const PICKUP_Y_INSET: f64 = 0.01f32 as f64;

const FRONT_SEAT_OFFSET: f32 = 0.2;
const BACK_SEAT_OFFSET: f32 = -0.6;
const ANIMAL_SEAT_SHIFT: f32 = 0.2;
const CHEST_BOAT_CONTAINER_SIZE: usize = 27;
const TIME_TO_EJECT: f32 = 60.0;
const BUBBLE_TIME: u8 = 60;
const BUBBLE_COLUMN_LAUNCH_SPEED: f64 = 0.6;
const BUBBLE_COLUMN_SINK_SPEED: f64 = 0.7;

#[derive(Clone, Copy)]
enum BubbleColumnDirection {
    Up,
    Down,
}

#[must_use]
pub const fn is_chest_boat(entity_type: &EntityType) -> bool {
    entity_type.id == EntityType::ACACIA_CHEST_BOAT.id
        || entity_type.id == EntityType::BAMBOO_CHEST_RAFT.id
        || entity_type.id == EntityType::BIRCH_CHEST_BOAT.id
        || entity_type.id == EntityType::CHERRY_CHEST_BOAT.id
        || entity_type.id == EntityType::DARK_OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::JUNGLE_CHEST_BOAT.id
        || entity_type.id == EntityType::MANGROVE_CHEST_BOAT.id
        || entity_type.id == EntityType::OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::PALE_OAK_CHEST_BOAT.id
        || entity_type.id == EntityType::POPLAR_CHEST_BOAT.id
        || entity_type.id == EntityType::SPRUCE_CHEST_BOAT.id
}

// Preserve the existing public name for plugins and downstream callers.
pub use AbstractBoat as BoatEntity;

/// Shared hull for boats, rafts and their chest variants.
pub struct AbstractBoat {
    pub vehicle: VehicleEntity,
    ticks_underwater: AtomicCell<f32>,
    status: AtomicCell<Option<BoatStatus>>,
    water_level: AtomicCell<f64>,
    land_friction: AtomicCell<f32>,
    last_yd: AtomicCell<f64>,
    surface_bubble_contact: AtomicCell<Option<BubbleColumnDirection>>,
    bubble_time: AtomicCell<u8>,
    paddle_positions: [AtomicCell<f32>; 2],
    left_paddle_moving: AtomicBool,
    right_paddle_moving: AtomicBool,
    bedrock_input: Mutex<BedrockBoatInputs>,
    bedrock_turn: AtomicCell<f32>,
    bedrock_paddle_timing: AtomicCell<BedrockPaddleTiming>,
    bedrock_motion_frame: AtomicCell<Option<BedrockMotionFrame>>,
    last_bedrock_correction: AtomicCell<Option<BedrockMotionFrame>>,
    bedrock_wave: Mutex<BedrockBoatWave>,
    bedrock_surface: AtomicCell<Option<BedrockBoatSurface>>,
    bedrock_row_time: AtomicCell<[f32; 2]>,
    bedrock_row_time_needs_repair: AtomicBool,
    inventory: Option<Arc<MinecartInventory>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BedrockBoatAttachment {
    rider: i32,
    revision: u64,
    motion_epoch: u64,
    teleport_id: i32,
}

#[derive(Clone, Copy)]
struct BedrockBoatInput {
    rider: i32,
    attachment: u64,
    motion_epoch: u64,
    teleport_id: i32,
    client_tick: u64,
    server_tick: i32,
    paddles: BedrockPaddleInput,
    predicted_pose: Option<(Vector3<f32>, Vector2<f32>)>,
}

#[derive(Default)]
struct BedrockBoatInputs {
    pending: VecDeque<BedrockBoatInput>,
    active: Option<BedrockBoatInput>,
}

impl BedrockBoatInputs {
    fn latest(&self) -> Option<BedrockBoatInput> {
        self.pending.back().copied().or(self.active)
    }

    fn next_fresh(&self, player: &Player) -> Option<BedrockBoatInput> {
        if player.is_movement_locked() {
            return None;
        }
        self.pending
            .iter()
            .copied()
            .find(|input| player.bedrock_input_is_recent(input.server_tick))
            .or_else(|| {
                self.active
                    .filter(|input| player.bedrock_input_is_recent(input.server_tick))
            })
    }

    fn consume_fresh(&mut self, player: &Player) -> Option<BedrockBoatInput> {
        if player.is_movement_locked() {
            return None;
        }
        while let Some(input) = self.pending.pop_front() {
            if player.bedrock_input_is_recent(input.server_tick) {
                self.active = Some(input);
                break;
            }
        }
        self.active
            .filter(|input| player.bedrock_input_is_recent(input.server_tick))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum BedrockPaddleInput {
    Analog([f32; 2]),
    ClassicTouch([bool; 2]),
}

impl BedrockPaddleInput {
    fn requested_strength(self) -> [f32; 2] {
        match self {
            Self::Analog(paddles) => paddles,
            Self::ClassicTouch(paddles) => paddles.map(|active| if active { 3.0 } else { 0.0 }),
        }
    }
}

#[derive(Clone, Copy)]
struct BedrockBoatControl {
    paddles: [f32; 2],
    input: Option<BedrockBoatInput>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BoatDriver {
    rider: i32,
    attachment: u64,
    bedrock: bool,
    movement_locked: bool,
}

struct BedrockBoatSteering {
    yaw: f32,
    turn: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BedrockMotionFrame {
    rider: i32,
    attachment: u64,
    motion_epoch: u64,
    teleport_id: i32,
    tick: u64,
    received_on: i32,
}

fn bedrock_input_is_fresh(player: &Player, received_on: i32) -> bool {
    !player.is_movement_locked() && player.bedrock_input_is_recent(received_on)
}

impl BedrockBoatInput {
    const fn matches_attachment(self, attachment: BedrockBoatAttachment) -> bool {
        self.rider == attachment.rider
            && self.attachment == attachment.revision
            && self.motion_epoch == attachment.motion_epoch
            && self.teleport_id == attachment.teleport_id
    }

    fn is_fresh(self, player: &Player) -> bool {
        bedrock_input_is_fresh(player, self.server_tick)
    }

    const fn motion_frame(self) -> BedrockMotionFrame {
        BedrockMotionFrame {
            rider: self.rider,
            attachment: self.attachment,
            motion_epoch: self.motion_epoch,
            teleport_id: self.teleport_id,
            tick: self.client_tick,
            received_on: self.server_tick,
        }
    }
}

fn uses_animal_boat_seat(passenger: &dyn EntityBase) -> bool {
    // Java's Hoglin extends Animal. Pumpkin exposes only its ageable capability.
    passenger.get_entity().entity_type == &EntityType::HOGLIN
        || passenger
            .get_mob()
            .and_then(|mob| mob.as_animal())
            .is_some()
}

/// Boat seat in local Java entity coordinates, before its yaw is applied.
pub(in crate::entity) fn local_passenger_seat(
    entity_type: &EntityType,
    passenger: &dyn EntityBase,
    index: usize,
    passenger_count: usize,
) -> Option<[f64; 3]> {
    let seats = entity_type.boat?;
    let mut offset = seats.single_passenger_x_offset;
    if passenger_count > 1 {
        offset = if index == 0 {
            FRONT_SEAT_OFFSET
        } else {
            BACK_SEAT_OFFSET
        };
        if uses_animal_boat_seat(passenger) {
            offset += ANIMAL_SEAT_SHIFT;
        }
    }
    Some([0.0, seats.ride_height, f64::from(offset)])
}

impl AbstractBoat {
    #[must_use]
    pub fn new(mut entity: Entity) -> Self {
        entity.blocks_building = true;
        entity.bedrock_flags_two.fetch_or(
            1i64 << (entity_data_flag::COLLIDABLE - 64),
            Ordering::Relaxed,
        );
        let inventory = is_chest_boat(entity.entity_type)
            .then(|| Arc::new(MinecartInventory::new(CHEST_BOAT_CONTAINER_SIZE)));
        let (uuid_high, uuid_low) = entity.entity_uuid.as_u64_pair();
        Self {
            vehicle: VehicleEntity::new(entity),
            ticks_underwater: AtomicCell::new(0.0),
            status: AtomicCell::new(None),
            water_level: AtomicCell::new(0.0),
            land_friction: AtomicCell::new(0.0),
            last_yd: AtomicCell::new(0.0),
            surface_bubble_contact: AtomicCell::new(None),
            bubble_time: AtomicCell::new(0),
            paddle_positions: Default::default(),
            left_paddle_moving: AtomicBool::new(false),
            right_paddle_moving: AtomicBool::new(false),
            bedrock_input: Mutex::new(BedrockBoatInputs::default()),
            bedrock_turn: AtomicCell::new(0.0),
            bedrock_paddle_timing: AtomicCell::new(BedrockPaddleTiming::default()),
            bedrock_motion_frame: AtomicCell::new(None),
            last_bedrock_correction: AtomicCell::new(None),
            bedrock_wave: Mutex::new(BedrockBoatWave::new(uuid_high ^ uuid_low)),
            bedrock_surface: AtomicCell::new(None),
            bedrock_row_time: AtomicCell::new([0.0; 2]),
            bedrock_row_time_needs_repair: AtomicBool::new(false),
            inventory,
        }
    }

    const fn max_passengers(&self) -> usize {
        if self.inventory.is_some() { 1 } else { 2 }
    }

    pub(crate) fn has_enough_space_for(&self, passenger: &Entity) -> bool {
        passenger.width() < self.vehicle.entity.width()
    }

    pub(crate) fn has_space_without_a_driver(&self) -> bool {
        let passengers = self
            .get_entity()
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        passengers.len() < self.max_passengers()
            && passengers
                .first()
                .is_none_or(|first| first.get_player().is_none())
    }

    fn is_client_controlled(&self) -> bool {
        self.driver_state().is_some_and(|driver| !driver.bedrock)
    }

    fn driver_state(&self) -> Option<BoatDriver> {
        let driver = self.get_controlling_passenger()?;
        let player = driver.get_player()?;
        let bedrock = match &*player.client {
            ClientPlatform::Java(_) => false,
            ClientPlatform::Bedrock(_) => true,
            ClientPlatform::SimulatedPlayer(_) => return None,
        };
        let rider = driver.get_entity();
        Some(BoatDriver {
            rider: rider.entity_id,
            attachment: rider.riding_revision(),
            bedrock,
            movement_locked: bedrock && player.is_movement_locked(),
        })
    }

    pub(crate) fn bedrock_attachment(&self, player: &Player) -> BedrockBoatAttachment {
        let rider = player.get_entity();
        BedrockBoatAttachment {
            rider: rider.entity_id,
            revision: rider.riding_revision(),
            motion_epoch: self.get_entity().vehicle_motion_epoch(),
            teleport_id: player.teleport_id_count.load(Ordering::Acquire),
        }
    }

    pub(crate) fn bedrock_attachment_is_current(
        &self,
        player: &Player,
        attachment: BedrockBoatAttachment,
    ) -> bool {
        self.bedrock_attachment(player) == attachment
            && player
                .get_entity()
                .get_vehicle()
                .is_some_and(|vehicle| std::ptr::eq(vehicle.get_entity(), self.get_entity()))
    }

    pub(crate) fn discard_bedrock_input(&self, player: &Player, attachment: BedrockBoatAttachment) {
        let mut inputs = self
            .bedrock_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if player.is_movement_locked()
            && inputs
                .latest()
                .is_some_and(|input| input.matches_attachment(attachment))
        {
            *inputs = BedrockBoatInputs::default();
            self.bedrock_motion_frame.store(None);
        }
    }

    pub(crate) fn set_bedrock_paddle_input(
        &self,
        player: &Player,
        attachment: BedrockBoatAttachment,
        tick: u64,
        paddles: BedrockPaddleInput,
        predicted_pose: Option<(Vector3<f32>, Vector2<f32>)>,
    ) {
        const MAX_PENDING_INPUTS: usize = 6;

        if self
            .get_controlling_passenger()
            .is_none_or(|driver| driver.get_entity().entity_id != attachment.rider)
        {
            return;
        }
        let input = BedrockBoatInput {
            rider: attachment.rider,
            attachment: attachment.revision,
            motion_epoch: attachment.motion_epoch,
            teleport_id: attachment.teleport_id,
            client_tick: tick,
            server_tick: player.tick_counter.load(Ordering::Relaxed),
            paddles,
            predicted_pose,
        };
        let Some(motion) = self
            .get_entity()
            .lock_vehicle_motion_if_current(attachment.motion_epoch)
        else {
            return;
        };
        let mut inputs = self
            .bedrock_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A remount can replace the queue while this producer waits. Recheck
        // the rider without nesting passenger locks inside the input lock.
        if player.get_entity().entity_id != attachment.rider
            || player.get_entity().riding_revision() != attachment.revision
            || player.teleport_id_count.load(Ordering::Acquire) != attachment.teleport_id
            || player.is_movement_locked()
        {
            return;
        }
        if let Some(previous) = inputs
            .latest()
            .filter(|previous| previous.matches_attachment(attachment))
        {
            if previous.client_tick >= tick {
                return;
            }
        } else {
            inputs.pending.clear();
            inputs.active = None;
            self.bedrock_turn.store(0.0);
        }
        if inputs.pending.len() >= MAX_PENDING_INPUTS {
            inputs.pending.pop_front();
        }
        inputs.pending.push_back(input);
        drop(inputs);
        drop(motion);
        if !self.bedrock_attachment_is_current(player, attachment) {
            return;
        }
        let [left, right] = paddles.requested_strength().map(|strength| strength != 0.0);
        if left != self.left_paddle_moving.load(Ordering::Relaxed)
            || right != self.right_paddle_moving.load(Ordering::Relaxed)
        {
            self.set_paddles(left, right);
        }
    }

    fn bedrock_control(&self, consume: bool) -> Option<BedrockBoatControl> {
        let driver = self.get_controlling_passenger()?;
        let player = driver.get_player()?;
        player.client.bedrock()?;
        let rider = driver.get_entity();
        let motion_epoch = self.get_entity().vehicle_motion_epoch();
        let mut inputs = self
            .bedrock_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !inputs.latest().is_some_and(|input| {
            input.rider == rider.entity_id
                && input.attachment == rider.riding_revision()
                && input.motion_epoch == motion_epoch
                && input.teleport_id == player.teleport_id_count.load(Ordering::Acquire)
        }) {
            self.bedrock_turn.store(0.0);
            return Some(BedrockBoatControl {
                paddles: [0.0; 2],
                input: None,
            });
        }
        let input = if consume {
            inputs.consume_fresh(player)
        } else {
            inputs.next_fresh(player)
        };
        Some(BedrockBoatControl {
            paddles: input.map_or([0.0; 2], |input| input.paddles.requested_strength()),
            input,
        })
    }

    fn step_bedrock_control(&self) -> Option<BedrockBoatControl> {
        let mut control = self.bedrock_control(true);
        let analog =
            control
                .and_then(|control| control.input)
                .and_then(|input| match input.paddles {
                    BedrockPaddleInput::Analog(paddles) => Some(paddles),
                    BedrockPaddleInput::ClassicTouch(_) => None,
                });
        let mut timing = self.bedrock_paddle_timing.load();
        if let (Some(control), Some(paddles)) = (&mut control, timing.tick(analog)) {
            control.paddles = paddles;
        }
        self.bedrock_paddle_timing.store(timing);
        control
    }

    /// The caller can hold the hull's motion lock while rechecking the packet.
    pub(crate) fn bedrock_motion_tick(
        &self,
        recipient: &Player,
        motion_epoch: u64,
    ) -> Option<VarULong> {
        let rider = recipient.get_entity();
        self.bedrock_motion_frame
            .load()
            .filter(|frame| {
                frame.rider == rider.entity_id
                    && frame.attachment == rider.riding_revision()
                    && frame.motion_epoch == motion_epoch
                    && frame.teleport_id == recipient.teleport_id_count.load(Ordering::Acquire)
                    && bedrock_input_is_fresh(recipient, frame.received_on)
            })
            .map(|frame| VarULong(frame.tick))
    }

    fn bedrock_horizontal_motion(
        &self,
        velocity: Vector3<f64>,
        friction: f32,
        control: Option<BedrockBoatControl>,
    ) -> Option<(f64, f64, BedrockBoatSteering, Option<BedrockBoatInput>)> {
        const LOW_SPEED_SQUARED: f32 = 0.01;
        const LOW_SPEED_TURN_BOOST: f32 = 1.6;
        const PADDLE_TORQUE: f32 = 30.0;

        let Some(BedrockBoatControl { paddles, input }) = control else {
            self.bedrock_turn.store(0.0);
            self.bedrock_motion_frame.store(None);
            return None;
        };
        let frame = input
            .filter(|input| input.predicted_pose.is_some())
            .map(BedrockBoatInput::motion_frame);
        let previous = self.bedrock_motion_frame.swap(frame);
        let prediction = input.filter(|_| frame.is_some() && frame != previous);
        let [left, right] = paddles.map(|strength| strength * BEDROCK_PADDLE_IMPULSE);
        // BoatMoveFrictionSystem damps the existing velocity and turn before
        // BoatMoveControl applies the new paddle impulse and its own friction.
        let x = velocity.x as f32 * friction;
        let z = velocity.z as f32 * friction;
        let mut thrust = left + right;
        let mut torque = (left - right) * PADDLE_TORQUE;
        if thrust != 0.0 && x * x + z * z < LOW_SPEED_SQUARED {
            thrust *= friction;
            torque *= LOW_SPEED_TURN_BOOST;
        }
        let turn = (self.bedrock_turn.load() * friction + torque) * friction;
        let yaw = wrap_degrees(self.get_entity().yaw.load() + turn);
        // The Bedrock controller rotates by (90 - wire yaw), equal to -internal yaw here.
        let (sin, cos) = (-yaw).to_radians().sin_cos();
        Some((
            f64::from((x + sin * thrust) * friction),
            f64::from((z + cos * thrust) * friction),
            BedrockBoatSteering { yaw, turn },
            prediction,
        ))
    }

    const VEHICLE_PREDICTION: u8 = 1;

    fn correct_bedrock_prediction(&self, input: BedrockBoatInput) {
        // Defaults used by the Bedrock ServerCorrectionPolicy for position and yaw.
        const POSITION_ERROR_SQUARED: f32 = 0.5;
        const YAW_ERROR_DEGREES: f32 = 0.5;
        const MIN_CORRECTION_INTERVAL: u64 = 5;

        let Some((predicted_position, predicted_rotation)) = input.predicted_pose else {
            return;
        };
        let frame = input.motion_frame();
        if self.last_bedrock_correction.load().is_some_and(|last| {
            last.rider == frame.rider
                && last.attachment == frame.attachment
                && last.motion_epoch == frame.motion_epoch
                && last.teleport_id == frame.teleport_id
                && frame.tick.saturating_sub(last.tick) <= MIN_CORRECTION_INTERVAL
        }) {
            return;
        }
        let Some(driver) = self.get_controlling_passenger() else {
            return;
        };
        let Some(player) = driver.get_player() else {
            return;
        };
        let Some(client) = player.client.bedrock() else {
            return;
        };
        let hull = self.get_entity();
        let rider = player.get_entity();
        let world = hull.world.load_full();
        let same_attachment = || {
            !hull.is_removed()
                && input.is_fresh(player)
                && rider.entity_id == input.rider
                && rider.riding_revision() == input.attachment
                && hull.vehicle_motion_epoch() == input.motion_epoch
                && player.teleport_id_count.load(Ordering::Acquire) == input.teleport_id
                && Arc::ptr_eq(&world, &hull.world.load())
                && Arc::ptr_eq(&world, &player.world())
        };
        if !same_attachment() {
            return;
        }
        let position = self.bedrock_pos().to_f32_lossy();
        let error = position - predicted_position;
        let position_error = error.x * error.x + error.y * error.y + error.z * error.z;
        let wire_yaw = hull.yaw.load() + BEDROCK_BOAT_YAW_OFFSET;
        let yaw = wrap_degrees(wire_yaw);
        let predicted_yaw = wrap_degrees(predicted_rotation.y);
        // The Bedrock correction policy excludes the seam band for both headings
        // before comparing their normalized difference.
        let both_near_seam = yaw.abs() > 180.0 - YAW_ERROR_DEGREES
            && predicted_yaw.abs() > 180.0 - YAW_ERROR_DEGREES;
        let yaw_error = !both_near_seam && (yaw - predicted_yaw).abs() >= YAW_ERROR_DEGREES;
        if position_error <= POSITION_ERROR_SQUARED && !yaw_error {
            return;
        }
        let rotation = Vector2::new(hull.pitch.load(), wire_yaw);
        let turn = self.bedrock_turn.load();
        let velocity = hull.velocity.load().to_f32_lossy();
        let packet = CCorrectPlayerMovePrediction {
            prediction_type: Self::VEHICLE_PREDICTION,
            pos: position,
            pos_delta: velocity,
            rotation,
            vehicle_angular_velocity: Some(turn),
            on_ground: hull.on_ground.load(Ordering::Relaxed),
            tick: VarULong(input.client_tick),
        };
        let Ok(data) = client.serialize_packet(&packet) else {
            return;
        };
        let expected = data.clone();
        client.try_enqueue_packet_data_projecting(
            data,
            || {
                let awaiting = player
                    .awaiting_teleport
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (awaiting.is_none()
                    && same_attachment()
                    && self.bedrock_pos().to_f32_lossy() == position
                    && hull.velocity.load().to_f32_lossy() == velocity
                    && hull.pitch.load().to_bits() == rotation.x.to_bits()
                    && (hull.yaw.load() + BEDROCK_BOAT_YAW_OFFSET).to_bits()
                        == rotation.y.to_bits()
                    && self.bedrock_turn.load().to_bits() == turn.to_bits()
                    && hull.on_ground.load(Ordering::Relaxed) == packet.on_ground)
                    .then_some(awaiting)
            },
            |data, primary, guard| {
                (guard.is_some() || (!primary && !Self::is_vehicle_prediction(&data, packet.tick)))
                    .then_some(data)
            },
            |data, _, guard| {
                if guard.is_some() && *data == expected {
                    self.last_bedrock_correction.store(Some(frame));
                }
            },
        );
    }

    fn is_vehicle_prediction(data: &bytes::Bytes, tick: VarULong) -> bool {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(data) else {
            return false;
        };
        let mut payload = payload.as_ref();
        i32::from(id) == CCorrectPlayerMovePrediction::PACKET_ID
            && u8::read(&mut payload).is_ok_and(|mode| mode == Self::VEHICLE_PREDICTION)
            && Vector3::<f32>::read(&mut payload).is_ok()
            && Vector3::<f32>::read(&mut payload).is_ok()
            && Vector2::<f32>::read(&mut payload).is_ok()
            && Option::<f32>::read(&mut payload).is_ok()
            && bool::read(&mut payload).is_ok()
            && VarULong::read(&mut payload).is_ok_and(|actual| actual == tick)
    }

    fn tick_underwater(&self, status: BoatStatus) {
        if !status.is_underwater() {
            self.ticks_underwater.store(0.0);
            return;
        }
        let ticks = (self.ticks_underwater.load() + 1.0).min(TIME_TO_EJECT);
        self.ticks_underwater.store(ticks);
        if ticks >= TIME_TO_EJECT {
            self.get_entity().eject_passengers();
        }
    }

    fn tick_bubble_column(&self) {
        let entity = self.get_entity();
        let previous = self.bubble_time.load();
        let contact = self.surface_bubble_contact.swap(None);
        let remaining = match contact {
            None => 0,
            Some(_) if previous == 0 => BUBBLE_TIME - 1,
            Some(_) => previous - 1,
        };
        if remaining == previous {
            return;
        }
        self.bubble_time.store(remaining);
        entity.set_synced_data(
            pumpkin_data::tracked_data::abstract_boat::ID_BUBBLE_TIME,
            VarInt(i32::from(remaining)),
        );
        if let Some(direction) = contact.filter(|_| remaining == 0) {
            let world = entity.world.load_full();
            let position = entity.pos.load();
            let epoch = entity.vehicle_motion_epoch();
            let still_current = || {
                !entity.is_removed()
                    && entity.pos.load() == position
                    && entity.vehicle_motion_epoch() == epoch
                    && Arc::ptr_eq(&world, &entity.world.load())
            };
            let event = match direction {
                BubbleColumnDirection::Up => EntityStatus::BoatLaunch,
                BubbleColumnDirection::Down => {
                    self.get_entity().eject_passengers();
                    EntityStatus::BoatSink
                }
            };
            if !still_current() {
                return;
            }
            world.broadcast_entity_event(entity, event, ActorEventID::None);
            if still_current() && !self.is_client_controlled() {
                let mut velocity = entity.velocity.load();
                match direction {
                    BubbleColumnDirection::Up => velocity.y = BUBBLE_COLUMN_LAUNCH_SPEED,
                    BubbleColumnDirection::Down => velocity.y -= BUBBLE_COLUMN_SINK_SPEED,
                }
                entity.velocity.store(velocity);
                if self.driver_state().is_some_and(|driver| driver.bedrock) {
                    entity.velocity_dirty.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    fn move_from_physics(
        &self,
        caller: &dyn EntityBase,
        surface_snap: Option<Vector3<f64>>,
        steering: Option<&BedrockBoatSteering>,
        continue_bedrock_move: impl FnOnce() -> bool,
    ) -> bool {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let from = entity.pos.load();
        let epoch = entity.vehicle_motion_epoch();
        let start = from + surface_snap.unwrap_or_default();
        let mut motion = entity.velocity.load();
        if surface_snap.is_some() {
            motion.y = 0.0;
        }
        let requested = start + motion;
        let update_rotation = if requested != from
            && let Some(server) = world.server.upgrade()
            && server.plugin_manager.has_handlers::<VehicleMoveEvent>()
        {
            let rotation = || {
                [
                    entity.yaw.load(),
                    entity.pitch.load(),
                    entity.head_yaw.load(),
                ]
                .map(f32::to_bits)
            };
            let before = steering.map(|_| rotation());
            let event = VehicleMoveEvent::new(entity.entity_id, from, requested);
            let event = server.plugin_manager.fire_blocking(&server, event);
            if entity.is_removed()
                || entity.pos.load() != from
                || entity.vehicle_motion_epoch() != epoch
                || !Arc::ptr_eq(&world, &entity.world.load())
            {
                return false;
            }
            let driver_current = continue_bedrock_move();
            if !driver_current || self.is_client_controlled() {
                if surface_snap.is_some() {
                    self.status.store(Some(BoatStatus::InAir));
                }
                return false;
            }
            if event.cancelled
                || !event.to.x.is_finite()
                || !event.to.y.is_finite()
                || !event.to.z.is_finite()
            {
                if surface_snap.is_some() {
                    self.status.store(Some(BoatStatus::InAir));
                }
                entity.velocity.store(Vector3::default());
                return true;
            }
            if event.to != requested {
                motion = event.to - start;
            }
            if let Some(offset) = surface_snap
                && !self.retains_water_entry_offset(offset)
            {
                // Retry the uncommitted water entry using the live surface on the next tick.
                self.status.store(Some(BoatStatus::InAir));
                return true;
            }
            before.is_none_or(|before| before == rotation())
        } else {
            true
        };
        if let Some(&BedrockBoatSteering { yaw, turn }) = steering {
            self.bedrock_turn.store(turn);
            if update_rotation {
                entity.set_rotation(yaw, entity.pitch.load());
            }
        }
        if surface_snap.is_some() {
            entity
                .velocity
                .store(entity.velocity.load().multiply(1.0, 0.0, 1.0));
            self.last_yd.store(0.0);
            entity.set_pos(start);
        }
        entity.move_entity(caller, motion)
    }

    pub(crate) fn additional_vertical_tick_movement(&self) -> f64 {
        // A fall can leave the first air-to-water surface search above the current hull.
        self.last_yd.load().abs() + 2.0
    }

    pub(crate) const fn container(&self) -> Option<&Arc<MinecartInventory>> {
        self.inventory.as_ref()
    }

    pub fn open_custom_inventory_screen(&self, player: &Arc<Player>) -> bool {
        let Some(inventory) = &self.inventory else {
            return false;
        };
        let entity_type = self.vehicle.entity.entity_type;
        let bedrock_key = if entity_type.id == EntityType::BAMBOO_CHEST_RAFT.id {
            translation::bedrock::ENTITY_CHEST_RAFT_NAME
        } else {
            translation::bedrock::ENTITY_CHEST_BOAT_NAME
        };
        let title = TextComponent::translate_cross(
            format!("entity.minecraft.{}", entity_type.resource_name),
            bedrock_key,
            [],
        );
        let opened = container::open(&self.vehicle.entity, player, inventory, title, false);
        if opened {
            let world = self.vehicle.entity.world.load();
            world.emit_game_event_with_context(
                GameEvent::ContainerOpen.name(),
                self.vehicle.entity.pos.load(),
                &GameEventContext::new(Some(player.as_ref()), None),
            );
            crate::entity::mob::piglin_ai::PiglinAi::anger_nearby_piglins(&world, player, true);
        }
        opened
    }

    fn tick_paddle_sounds(&self, world: &crate::world::World) {
        use pumpkin_data::sound::Sound;
        use pumpkin_protocol::{IdOr, java::client::play::CSoundEffect};
        use std::f32::consts::{FRAC_PI_4, FRAC_PI_8, TAU};

        let entity = self.get_entity();
        for (index, moving) in [&self.left_paddle_moving, &self.right_paddle_moving]
            .iter()
            .enumerate()
        {
            let phase = &self.paddle_positions[index];
            if !moving.load(Ordering::Relaxed) || self.get_controlling_passenger().is_none() {
                phase.store(0.0);
                continue;
            }
            let old = phase.load();
            let next = old + FRAC_PI_8;
            phase.store(next);
            // AbstractBoat includes both endpoints, even on consecutive ticks.
            if entity.is_silent() || old % TAU > FRAC_PI_4 || next % TAU < FRAC_PI_4 {
                continue;
            }
            let sound = match self.get_status() {
                BoatStatus::OnLand => Sound::EntityBoatPaddleLand,
                BoatStatus::InAir => continue,
                _ => Sound::EntityBoatPaddleWater,
            };
            let view = self.get_looking_vector();
            let side = if index == 0 { 1.0 } else { -1.0 };
            let pos = entity
                .pos
                .load()
                .add_raw(side * view.z, 0.0, -side * view.x);
            let packet = CSoundEffect::new(
                IdOr::Id(sound as u16),
                self.sound_source(),
                &pos,
                1.0,
                0.8 + 0.4 * rand::random::<f32>(),
                rand::random(),
            );
            crate::world::World::broadcast_java_players(
                &packet,
                world
                    .players
                    .load()
                    .iter()
                    .filter(|player| player.position().squared_distance_to_vec(&pos) < 16.0 * 16.0),
            );
        }
    }

    pub fn set_paddles(&self, left: bool, right: bool) {
        self.left_paddle_moving.store(left, Ordering::Relaxed);
        self.right_paddle_moving.store(right, Ordering::Relaxed);

        let entity = self.get_entity();
        entity.set_synced_data(ID_PADDLE_LEFT, left);
        entity.set_synced_data(ID_PADDLE_RIGHT, right);
    }

    fn tick_contacts(&self, world: &crate::world::World, still_current: impl Fn() -> bool) {
        let entity = self.get_entity();
        // Vanilla AbstractBoat.tick checks boarding even for a stationary, empty boat.
        let bounds = entity
            .bounding_box
            .load()
            .expand(PICKUP_RANGE, -PICKUP_Y_INSET, PICKUP_RANGE);
        let add_new_passengers = self.get_controlling_passenger().is_none();
        for other in world.get_all_at_box(&bounds) {
            if !still_current() {
                return;
            }
            let passenger = other.get_entity();
            if passenger.entity_id == entity.entity_id
                || other.is_spectator()
                || !world.has_vehicle_contact(passenger, &bounds)
                || !world.is_pushable_by_vehicle(other.as_ref())
                || !is_allowed_by_team_rules(self.get_team().as_ref(), other.get_team().as_ref())
                || other.has_passenger(self)
            {
                continue;
            }

            if add_new_passengers
                && self.has_space_without_a_driver()
                && !other.is_passenger()
                && self.has_enough_space_for(passenger)
                && other.get_living_entity().is_some()
                && !passenger
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_CANNOT_BE_PUSHED_ONTO_BOATS)
            {
                // The remaining Entity.startRiding checks may reject boarding without a push.
                if !other.can_ride(self)
                    || entity.is_submerged_in_water()
                    || self.is_passenger_of_same_vehicle(other.as_ref())
                {
                    // Shulker.startRiding resets its attachment even when vanilla checks fail.
                    other.on_started_riding();
                    continue;
                }
                let Some(vehicle) = world.get_entity_by_id(entity.entity_id) else {
                    continue;
                };
                entity.board_vehicle_contact(
                    &vehicle,
                    &other,
                    self.max_passengers(),
                    &still_current,
                    || {
                        world.has_vehicle_contact(passenger, &bounds)
                            && world.is_pushable_by_vehicle(other.as_ref())
                            && self.has_enough_space_for(passenger)
                            && !entity.is_submerged_in_water()
                            && self.get_controlling_passenger().is_none()
                    },
                );
            } else {
                crate::entity::push_contact(self, other.as_ref(), |entity, push| {
                    entity.push_by(push);
                });
            }
        }
    }
}

impl EntityBase for AbstractBoat {
    fn on_remove(&self, reason: crate::entity::RemovalReason) {
        if let Some(container) = &self.inventory {
            container.drop_on_removal(&self.vehicle.entity, reason);
        }
    }

    fn bedrock_y_offset(&self) -> f64 {
        BEDROCK_BOAT_ORIGIN_Y
    }

    fn bedrock_pos(&self) -> Vector3<f64> {
        self.bedrock_surface_position()
    }

    fn do_water_splash_effect(&self, caller: &dyn EntityBase) {
        self.splash_into_water(caller);
    }

    fn entity_bedrock_spawn_metadata(&self) -> Option<SyncedActorDataList> {
        let name = self.get_entity().entity_type.resource_name;
        let variant = match name {
            "spruce_boat" | "spruce_chest_boat" => 1,
            "birch_boat" | "birch_chest_boat" => 2,
            "jungle_boat" | "jungle_chest_boat" => 3,
            "acacia_boat" | "acacia_chest_boat" => 4,
            "dark_oak_boat" | "dark_oak_chest_boat" => 5,
            "mangrove_boat" | "mangrove_chest_boat" => 6,
            "bamboo_raft" | "bamboo_chest_raft" => 7,
            "cherry_boat" | "cherry_chest_boat" => 8,
            "pale_oak_boat" | "pale_oak_chest_boat" => 9,
            "poplar_boat" | "poplar_chest_boat" => 10,
            _ => 0,
        };
        let mut metadata = SyncedActorDataList::new();
        metadata.set(entity_data_key::VARIANT, MetadataValue::Int(variant));
        metadata.set(entity_data_key::IS_BUOYANT, MetadataValue::Byte(1));
        metadata.set(
            entity_data_key::BUOYANCY_DATA,
            MetadataValue::String(BEDROCK_BOAT_BUOYANCY.to_owned()),
        );
        self.add_bedrock_row_time_metadata(&mut metadata);
        Some(metadata)
    }

    fn vehicle_contact_tick_reach(&self) -> Option<f64> {
        Some(PICKUP_RANGE)
    }

    fn vehicle_requires_serial_tick(&self) -> bool {
        // An automatic exit can put a rider beyond the hull's planned contact area.
        (self.bubble_time.load() == 1 || self.ticks_underwater.load() >= TIME_TO_EJECT - 1.0)
            && self.get_entity().has_passengers()
    }

    fn dismount_location_for_passenger(&self, passenger: &dyn EntityBase) -> Vector3<f64> {
        self.vehicle_dismount_position(passenger, &|| true)
            .unwrap_or_else(|| crate::entity::dismount_helper::vehicle_top(self.get_entity()))
    }

    fn vehicle_dismount_position(
        &self,
        passenger: &dyn EntityBase,
        still_current: &dyn Fn() -> bool,
    ) -> Option<Vector3<f64>> {
        crate::entity::dismount_helper::try_boat_dismount_location(
            self.get_entity(),
            passenger,
            still_current,
        )
    }

    fn passenger_attachment_point(
        &self,
        passenger: &dyn EntityBase,
        index: usize,
    ) -> Option<Vector3<f64>> {
        let entity = self.get_entity();
        let passenger_count = entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        let seat = local_passenger_seat(entity.entity_type, passenger, index, passenger_count)?;
        Some(crate::entity::attachment_point(
            seat,
            1.0,
            entity.yaw.load(),
        ))
    }

    fn get_controlling_passenger(&self) -> Option<Arc<dyn EntityBase>> {
        self.get_entity()
            .get_first_passenger()
            .filter(|passenger| passenger.get_player().is_some())
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(inventory) = &self.inventory {
            inventory.write_nbt(nbt);
        }
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        if let Some(inventory) = &self.inventory {
            inventory.read_nbt(nbt);
        }
    }

    /// Vanilla `AbstractBoat.checkFallDamage`: no `fallOn`, water below stops the fall.
    fn check_fall_damage(&self, caller: &dyn EntityBase, y_motion: f64, on_ground: bool) {
        self.update_last_vertical_speed();
        let entity = &self.vehicle.entity;
        if caller.is_passenger() {
            return;
        }
        if on_ground {
            entity.fall_distance.store(0.0);
            return;
        }
        let water_below = entity.world.load().fluid_state_has_tag(
            &entity.block_pos.load().down(),
            &pumpkin_data::tag::Fluid::MINECRAFT_WATER,
        );
        if !water_below && y_motion < 0.0 {
            entity
                .fall_distance
                .store(entity.fall_distance.load() - f64::from(y_motion as f32));
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.vehicle.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn has_container_inventory(&self) -> bool {
        self.inventory.is_some()
    }

    fn get_container_inventory(&self) -> Option<Arc<dyn Inventory>> {
        let container = self
            .inventory
            .as_ref()?
            .shared_container(&self.vehicle.entity)?;
        Some(container as Arc<dyn Inventory>)
    }

    fn on_above_bubble_column(&self, drag_down: bool, _pos: &BlockPos) {
        self.surface_bubble_contact.store(Some(if drag_down {
            BubbleColumnDirection::Down
        } else {
            BubbleColumnDirection::Up
        }));
        if !self.status.load().is_some_and(BoatStatus::is_underwater) && rand::random_ratio(1, 100)
        {
            let driver = self.get_controlling_passenger();
            let entity = self.get_entity();
            entity.world.load().emit_game_event_with_context(
                GameEvent::Splash.name(),
                entity.pos.load(),
                &GameEventContext::new(driver.as_deref(), None),
            );
        }
    }

    fn on_inside_bubble_column(&self, drag_down: bool) {
        if !self.is_client_controlled() {
            crate::block::blocks::bubble_column::push_entity(self.get_entity(), drag_down, false);
        }
    }

    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        let entity = self.get_entity();
        let tick_start = entity.pos.load();
        let world = entity.world.load_full();
        let epoch = entity.vehicle_motion_epoch();
        let still_at_start = || {
            !entity.is_removed()
                && entity.pos.load() == tick_start
                && entity.vehicle_motion_epoch() == epoch
                && Arc::ptr_eq(&world, &entity.world.load())
        };
        self.surface_bubble_contact.store(None);
        let status = self.get_status();
        let old_status = self.status.swap(Some(status));
        self.tick_underwater(status);
        if !still_at_start() {
            return;
        }
        self.vehicle.tick();
        if !still_at_start() {
            return;
        }
        entity.update_last_pos();
        entity.base_tick(caller);
        if !still_at_start() {
            return;
        }

        if (self.get_controlling_passenger().is_none()
            || self
                .bedrock_control(false)
                .is_some_and(|control| control.paddles == [0.0; 2]))
            && (self.left_paddle_moving.load(Ordering::Relaxed)
                || self.right_paddle_moving.load(Ordering::Relaxed))
        {
            self.set_paddles(false, false);
        }
        let (paddles, prediction);
        let row_driver = self.driver_state();
        if row_driver.is_some_and(|driver| !driver.bedrock) {
            self.bedrock_motion_frame.store(None);
            self.bedrock_paddle_timing
                .store(BedrockPaddleTiming::default());
            entity.velocity.store(Vector3::default());
            (paddles, prediction) = (None, None);
        } else {
            // AbstractBoat floats using the status sampled before passenger ejection.
            let driver = row_driver.filter(|driver| driver.bedrock && !driver.movement_locked);
            let previous_velocity = entity.velocity.load();
            let step = self.float_boat(status, old_status);
            (paddles, prediction) = (step.paddles, step.prediction);
            let steering_velocity = entity.velocity.load();
            let steering = step.steering.as_ref();
            if !self.move_from_physics(caller, step.water_entry_offset, steering, || {
                if driver.is_none() || self.driver_state() == driver {
                    return true;
                }
                // A callback may supply its own velocity. Discard only the superseded input.
                if entity.velocity.load() == steering_velocity {
                    entity.velocity.store(Vector3::new(
                        previous_velocity.x,
                        steering_velocity.y,
                        previous_velocity.z,
                    ));
                }
                self.bedrock_turn.store(0.0);
                self.bedrock_motion_frame.store(None);
                false
            }) {
                return;
            }
        }

        // Each pass has its own visited set. The second starts from the old position after the history is drained.
        if !entity.apply_recorded_vehicle_block_effects(self, tick_start)
            || !entity.apply_vehicle_block_effects_from(self, tick_start)
        {
            return;
        }
        let contact_position = entity.pos.load();
        if let Some(status) = self.status.load() {
            self.tick_bedrock_surface(status);
        }
        self.tick_bubble_column();
        let still_at_contact_position = || {
            !entity.is_removed()
                && entity.vehicle_motion_epoch() == epoch
                && entity.pos.load() == contact_position
                && Arc::ptr_eq(&world, &entity.world.load())
        };
        if still_at_contact_position() {
            self.tick_paddle_sounds(&world);
            self.tick_contacts(&world, still_at_contact_position);
            if still_at_contact_position() {
                self.tick_bedrock_row_time(paddles, row_driver);
            }
            if let Some(input) = prediction
                && still_at_contact_position()
            {
                self.correct_bedrock_prediction(input);
            }
        }
    }

    fn can_push_contact(&self, other: &dyn EntityBase) -> bool {
        let own_bounds = self.get_entity().bounding_box.load();
        let other = other.get_entity();
        let other_bottom = other.bounding_box.load().min.y;
        if other.entity_type.boat.is_some() {
            other_bottom < own_bounds.max.y
        } else {
            other_bottom <= own_bounds.min.y
        }
    }

    fn on_rider_positioned(&self, passenger: &dyn EntityBase) {
        let rider = passenger.get_entity();
        if passenger
            .get_player()
            .is_some_and(|player| player.client.bedrock().is_some())
            || rider
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_CAN_TURN_IN_BOATS)
        {
            return;
        }

        let hull = self.get_entity();
        let mob = passenger.get_mob();
        let animal_seat_yaw = if uses_animal_boat_seat(passenger)
            && hull
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
                == self.max_passengers()
        {
            if rider.entity_id % 2 == 0 {
                90.0
            } else {
                270.0
            }
        } else {
            0.0
        };
        let body_yaw = hull.yaw.load() + animal_seat_yaw;
        rider.body_yaw.store(body_yaw);
        if let Some(mob) = mob {
            rider.yaw.store(body_yaw);
            let head_yaw = rider.head_yaw.load();
            let delta = wrap_degrees(body_yaw - head_yaw);
            let limit = mob.get_max_head_rotation();
            rider
                .head_yaw
                .store(head_yaw + delta - delta.clamp(-limit, limit));
        } else {
            let yaw = rider.yaw.load();
            let delta = wrap_degrees(yaw - body_yaw);
            rider.yaw.store(yaw + delta.clamp(-105.0, 105.0) - delta);
        }
    }

    fn can_hit(&self) -> bool {
        self.vehicle.entity.is_alive()
    }

    fn is_collidable(&self, _entity: Option<&dyn EntityBase>) -> bool {
        true
    }

    fn max_passengers(&self) -> usize {
        self.max_passengers()
    }

    fn can_add_passenger(&self, passenger: &dyn EntityBase) -> bool {
        let hull = self.get_entity();
        hull.has_open_seat(passenger, self.max_passengers()) && !hull.is_submerged_in_water()
    }

    fn kill(&self, _caller: &dyn EntityBase) {
        self.vehicle.kill();
    }

    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        VehicleEntity::ignore_explosion(explosion, world)
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let entity = self.get_entity();
        if !entity.is_alive() {
            return true;
        }
        let cause = cause.or(source);
        let world = entity.world.load_full();
        let still_current = || self.vehicle.is_alive_in(&world);
        if entity.is_invulnerable_to(&damage_type, cause)
            || !self.vehicle.damage_event_allows(amount, source)
        {
            return false;
        }
        if !still_current() {
            return entity.is_removed();
        }
        let destroys = self.vehicle.hurt(amount, cause, false);
        let creative = super::vehicle::creative_attacker(cause);
        if !destroys && !creative {
            return true;
        }
        if !still_current() {
            return entity.is_removed();
        }
        let removed = if destroys {
            let item = Item::from_registry_key(entity.entity_type.resource_name);
            self.vehicle
                .destroy(&world, source, item, self.inventory.is_some())
        } else {
            self.vehicle.discard(&world, source)
        };
        removed || entity.is_removed()
    }

    fn interact(&self, player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        let available = || self.ticks_underwater.load() < TIME_TO_EJECT;
        if self.inventory.is_some()
            && (player.get_entity().is_sneaking()
                || !available()
                || !self.can_add_passenger(player.as_ref()))
        {
            let _ = self.open_custom_inventory_screen(player);
            return true;
        }

        self.get_entity()
            .mount_vehicle_by_interaction(player, available)
    }

    fn set_paddle_state(&self, left: bool, right: bool) {
        self.set_paddles(left, right);
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn is_pushable(&self) -> bool {
        true
    }

    fn get_air_drag(&self) -> f64 {
        1.0
    }

    fn get_gravity(&self) -> f64 {
        if self.get_entity().has_no_gravity() {
            0.0
        } else {
            super::DEFAULT_GRAVITY
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn submerged_chest_boat_opens_instead_of_boarding()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let boat = Arc::new(AbstractBoat::new(Entity::new(
            world.clone(),
            player.get_entity().pos.load(),
            &EntityType::OAK_CHEST_BOAT,
        )));
        assert!(world.spawn_entity(boat.clone()));
        boat.ticks_underwater.store(TIME_TO_EJECT);
        let screen = || {
            player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        let before = screen();
        assert!(boat.interact(&player, &mut ItemStack::EMPTY.clone()));
        assert!(!Arc::ptr_eq(&before, &screen()));
        assert!(!player.get_entity().has_vehicle());
        world.level.shutdown().await;
        Ok(())
    }
}
