// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

use crate::{
    bedrock::types::{ItemStackRequest, PlayerBlockAction, PlayerInventoryAction},
    codec::bitset::Bitset,
    serial::PacketRead,
};

/// Sent by the client every tick to transmit player movement, view orientation, and input state under server authoritative movement.
#[derive(Debug, PacketRead)]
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
    #[serial(varint)]
    pub input_mode: u32,
    /// Client play mode (screen, VR, etc.).
    #[serial(varint)]
    pub play_mode: u32,
    /// Touch or crosshair interaction model.
    #[serial(varint)]
    pub interaction_model: i32,
    /// Pitch angle when an interaction occurred.
    pub interact_pitch: f32,
    /// Yaw angle when an interaction occurred.
    pub interact_yaw: f32,
    /// Client world simulation tick number.
    #[serial(varint)]
    pub tick: u64,
    /// Positional delta since the previous input tick.
    pub delta: Vector3<f32>,
    /// Optional item use action performed during this tick.
    pub item_interaction: Option<PlayerInventoryAction>,
    /// Optional item stack request embedded into the movement tick.
    pub item_stack_request: Option<ItemStackRequest>,
    /// Optional block destruction or interaction actions executed during this tick.
    #[serial(max_items = 100)]
    pub block_actions: Option<Vec<PlayerBlockAction>>,
    /// Predicted vehicle rotation if riding an entity.
    pub vehicle_rotation: Option<Vector2<f32>>,
    /// Unique entity ID of the ridden vehicle.
    #[serial(varint)]
    pub vehicle_unique_id: Option<i64>,
    /// Analog movement stick input values.
    pub analog_move: Vector2<f32>,
    /// Camera orientation vector for camera-relative movement.
    pub camera_orientation: Vector3<f32>,
    /// Unclamped raw movement input vector.
    pub raw_move: Vector2<f32>,
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;
    use crate::{
        codec::{var_int::VarInt, var_uint::VarUInt, var_ulong::VarULong},
        serial::PacketWrite,
    };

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
        assert_eq!(packet.interaction_model, -1);
    }

    fn auth_input_with_block_actions(count: u32) -> Vec<u8> {
        let mut bytes = auth_input_prefix();
        bytes.extend_from_slice(&[0, 1, 2, 3]);
        for value in [1.0f32, 2.0] {
            value.write(&mut bytes).unwrap();
        }
        bytes.extend_from_slice(&[0xac, 0x02]);
        for value in [3.0f32, 4.0, 5.0] {
            value.write(&mut bytes).unwrap();
        }
        bytes.extend_from_slice(&[0, 0, 1]);
        VarUInt(count).write(&mut bytes).unwrap();
        for _ in 0..count {
            bytes.extend_from_slice(&[0, 2, 4, 5, 2]);
        }
        bytes.push(1);
        for value in [6.0f32, 7.0] {
            value.write(&mut bytes).unwrap();
        }
        bytes.extend_from_slice(&[1, 9]);
        for value in 8u8..15 {
            f32::from(value).write(&mut bytes).unwrap();
        }
        bytes
    }

    #[test]
    fn auth_input_reads_fields_in_endstone_order() {
        let bytes = auth_input_with_block_actions(100);
        let mut reader = bytes.as_slice();
        let packet = SPlayerAuthInput::read(&mut reader).unwrap();
        assert!(reader.is_empty());
        assert_eq!(packet.input_mode, 1);
        assert_eq!(packet.play_mode, 2);
        assert_eq!(packet.interaction_model, -2);
        assert_eq!([packet.interact_pitch, packet.interact_yaw], [1.0, 2.0]);
        assert_eq!(packet.tick, 300);
        assert_eq!(packet.delta, Vector3::new(3.0, 4.0, 5.0));
        assert!(packet.item_interaction.is_none());
        assert!(packet.item_stack_request.is_none());
        let actions = packet.block_actions.unwrap();
        assert_eq!(actions.len(), 100);
        assert_eq!(actions[99].block_pos.0, Vector3::new(1, 2, -3));
        assert_eq!(actions[99].face, 1);
        assert_eq!(packet.vehicle_rotation, Some(Vector2::new(6.0, 7.0)));
        assert_eq!(packet.vehicle_unique_id, Some(-5));
        assert_eq!(packet.analog_move, Vector2::new(8.0, 9.0));
        assert_eq!(packet.camera_orientation, Vector3::new(10.0, 11.0, 12.0));
        assert_eq!(packet.raw_move, Vector2::new(13.0, 14.0));
    }

    #[test]
    fn auth_input_rejects_more_than_100_block_actions() {
        let bytes = auth_input_with_block_actions(101);
        let error = SPlayerAuthInput::read(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn auth_input_rejects_out_of_range_flags() {
        for flag in [-1, 66] {
            let mut bytes = auth_input_prefix();
            VarUInt(1).write(&mut bytes).unwrap();
            VarInt(flag).write(&mut bytes).unwrap();
            let error = SPlayerAuthInput::read(&mut bytes.as_slice()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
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
