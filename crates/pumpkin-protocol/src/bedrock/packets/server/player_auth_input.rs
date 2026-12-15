use std::io::{Error, ErrorKind, Read};

use pumpkin_macros::packet;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};

use super::player_action::PlayerActionType;
use crate::{
    bedrock::types::{ItemStackRequest, PlayerBlockAction, PlayerInventoryAction},
    codec::{
        bitset::Bitset, var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong,
    },
    serial::PacketRead,
};

/// Sent by the client every tick to transmit player movement, view orientation, and input state under server authoritative movement.
#[derive(Debug)]
#[packet(144)]
pub struct SPlayerAuthInput {
    /// Pitch rotation angle in degrees.
    pub pitch: f32,
    /// Yaw rotation angle in degrees.
    pub yaw: f32,
    /// Absolute player position in world space.
    pub position: Vector3<f32>,
    /// Movement vector created from directional input controls (WASD / analog stick).
    pub move_vec: Vector2<f32>,
    /// Horizontal head yaw rotation angle in degrees.
    pub head_yaw: f32,
    /// Bitset of active input flags for the current tick.
    pub input_data: Bitset<66>,
    /// Input device mode used by the client (mouse, touch, gamepad).
    pub input_mode: VarUInt,
    /// Client play mode (screen, VR, etc.).
    pub play_mode: VarUInt,
    /// Touch or crosshair interaction model.
    pub interaction_model: VarInt,
    /// Pitch angle when an interaction occurred.
    pub interact_pitch: f32,
    /// Yaw angle when an interaction occurred.
    pub interact_yaw: f32,
    /// Client world simulation tick number.
    pub tick: VarULong,
    /// Positional delta since the previous input tick.
    pub delta: Vector3<f32>,
    /// Optional block destruction or interaction actions executed during this tick.
    pub block_actions: Option<Vec<PlayerBlockAction>>,
    /// Optional item use action performed during this tick.
    pub item_interaction: Option<PlayerInventoryAction>,
    /// Optional item stack request embedded into the movement tick.
    pub item_stack_request:
        Option<crate::bedrock::packets::server::item_stack_request::SItemStackRequest>,
    /// Predicted vehicle rotation if riding an entity.
    pub vehicle_rotation: Option<Vector2<f32>>,
    /// Unique entity ID of the ridden vehicle.
    pub vehicle_unique_id: Option<VarLong>,
    /// Analog movement stick input values.
    pub analog_move: Vector2<f32>,
    /// Camera orientation vector for camera-relative movement.
    pub camera_orientation: Vector3<f32>,
    /// Unclamped raw movement input vector.
    pub raw_move: Vector2<f32>,
}

impl PacketRead for SPlayerAuthInput {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let pitch = f32::read(reader)?;
        let yaw = f32::read(reader)?;
        let position = Vector3::<f32>::read(reader)?;
        let move_vec = Vector2::<f32>::read(reader)?;
        let head_yaw = f32::read(reader)?;
        let mut input_data = Bitset::<66>::default();
        let count = VarUInt::read(reader)?.0;
        if count > 66 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("too many player input flags: {count}"),
            ));
        }
        for _ in 0..count {
            let flag = VarInt::read(reader)?.0;
            if !(0..66).contains(&flag) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("invalid player input flag {flag}"),
                ));
            }
            if input_data.get(flag as usize) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("duplicate player input flag {flag}"),
                ));
            }
            input_data.set(flag as usize, true);
        }
        let input_mode = VarUInt::read(reader)?;
        let play_mode = VarUInt::read(reader)?;
        let interaction_model = VarInt::read(reader)?;
        let interact_pitch = f32::read(reader)?;
        let interact_yaw = f32::read(reader)?;
        let tick = VarULong::read(reader)?;
        let delta = Vector3::<f32>::read(reader)?;

        // 1. Perform Item Interaction
        let item_interaction = if bool::read(reader)? {
            Some(PlayerInventoryAction::read(reader)?)
        } else {
            None
        };

        // 2. Item Stack Request
        let item_stack_request = if bool::read(reader)? {
            Some(ItemStackRequest::read(reader)?)
        } else {
            None
        };

        // 3. Block Actions
        let block_actions = if bool::read(reader)? {
            let count = VarUInt::read(reader)?.0 as usize;
            if count > 1024 {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "block_actions count exceeds limit",
                ));
            }
            let mut actions = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                actions.push(PlayerBlockAction::read(reader)?);
            }
            Some(actions)
        } else {
            None
        };

        // 4. Vehicle Info (Matches Go logic)
        let vehicle_rotation = bool::read(reader)?
            .then(|| Vector2::<f32>::read(reader))
            .transpose()?;
        let vehicle_unique_id = bool::read(reader)?
            .then(|| VarLong::read(reader))
            .transpose()?;

        // 5. Trailing Data
        let analog_move = Vector2::<f32>::read(reader)?;
        let camera_orientation = Vector3::<f32>::read(reader)?;
        let raw_move = Vector2::<f32>::read(reader)?;

        Ok(Self {
            pitch,
            yaw,
            position,
            move_vec,
            head_yaw,
            input_data,
            input_mode,
            play_mode,
            interaction_model,
            interact_pitch,
            interact_yaw,
            tick,
            delta,
            block_actions,
            item_interaction,
            item_stack_request,
            vehicle_rotation,
            vehicle_unique_id,
            analog_move,
            camera_orientation,
            raw_move,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial::PacketWrite;

    fn auth_input_prefix() -> Vec<u8> {
        let mut bytes = Vec::new();
        for _ in 0..8 {
            0.0f32.write(&mut bytes).unwrap();
        }
        bytes
    }

    #[test]
    fn auth_input_reads_flag_list_and_signed_interaction_model() {
        let mut bytes = auth_input_prefix();
        VarUInt(2).write(&mut bytes).unwrap();
        VarInt(48).write(&mut bytes).unwrap();
        VarInt(65).write(&mut bytes).unwrap();
        VarUInt(0).write(&mut bytes).unwrap();
        VarUInt(0).write(&mut bytes).unwrap();
        VarInt(-1).write(&mut bytes).unwrap();
        0.0f32.write(&mut bytes).unwrap();
        0.0f32.write(&mut bytes).unwrap();
        VarULong(0).write(&mut bytes).unwrap();
        for _ in 0..3 {
            0.0f32.write(&mut bytes).unwrap();
        }
        for _ in 0..5 {
            false.write(&mut bytes).unwrap();
        }
        for _ in 0..7 {
            0.0f32.write(&mut bytes).unwrap();
        }

        let mut reader = bytes.as_slice();
        let packet = SPlayerAuthInput::read(&mut reader).unwrap();
        assert!(reader.is_empty());
        assert!(packet.input_data.get(48usize));
        assert!(packet.input_data.get(65usize));
        assert_eq!(packet.interaction_model, VarInt(-1));
    }

    #[test]
    fn auth_input_rejects_duplicate_flags() {
        let mut bytes = auth_input_prefix();
        VarUInt(2).write(&mut bytes).unwrap();
        VarInt(1).write(&mut bytes).unwrap();
        VarInt(1).write(&mut bytes).unwrap();

        let error = SPlayerAuthInput::read(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}
