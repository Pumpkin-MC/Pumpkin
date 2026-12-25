use std::io::Write;

use pumpkin_data::packet::clientbound::play::PLAYER_POSITION;
use pumpkin_macros::java_packet;
use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

use crate::{
    ClientPacket, PositionFlag, ServerPacket, VarInt, WritingError, ser::NetworkReadExt,
    ser::NetworkWriteExt,
};

/// Updates the player's position and rotation on the client.
///
/// Commonly known as the "Teleport Packet," this is sent by the server to
/// force a change in the player's location. The client must respond with a
/// `Teleport Confirm` packet matching the `teleport_id`.
#[java_packet(PLAYER_POSITION)]
pub struct CPlayerPosition {
    /// A unique ID for this teleport. The client must echo this back
    /// to confirm the teleport was processed.
    pub teleport_id: VarInt,
    /// The absolute or relative target position.
    pub position: Vector3<f64>,
    /// The intended velocity of the player after teleporting.
    pub delta: Vector3<f64>,
    /// The horizontal rotation (0-360 degrees).
    pub yaw: f32,
    /// The vertical rotation (-90 to 90 degrees).
    pub pitch: f32,
    /// A set of flags determining which of the above fields are relative (~).
    pub relatives: Vec<PositionFlag>,
}

impl CPlayerPosition {
    /// Identifies position packets after an outgoing protocol translator has run.
    #[must_use]
    pub const fn wire_id(version: JavaMinecraftVersion) -> Option<i32> {
        use JavaMinecraftVersion as V;

        Some(match version {
            V::V_1_7_2 | V::V_1_7_6 | V::V_1_8 => 0x08,
            V::V_1_9
            | V::V_1_9_1
            | V::V_1_9_2
            | V::V_1_9_3
            | V::V_1_10
            | V::V_1_11
            | V::V_1_11_1
            | V::V_1_12 => 0x2e,
            V::V_1_12_1 | V::V_1_12_2 => 0x2f,
            V::V_1_13 | V::V_1_13_1 | V::V_1_13_2 => 0x32,
            V::V_1_16_2 | V::V_1_16_3 | V::V_1_16_4 => 0x34,
            V::V_1_14
            | V::V_1_14_1
            | V::V_1_14_2
            | V::V_1_14_3
            | V::V_1_14_4
            | V::V_1_16
            | V::V_1_16_1 => 0x35,
            V::V_1_15 | V::V_1_15_1 | V::V_1_15_2 | V::V_1_19 => 0x36,
            V::V_1_17 | V::V_1_17_1 | V::V_1_18 | V::V_1_18_2 | V::V_1_19_3 => 0x38,
            V::V_1_19_1 => 0x39,
            V::V_1_19_4 | V::V_1_20 => 0x3c,
            V::V_1_20_2 | V::V_1_20_3 => 0x3e,
            V::V_1_20_5 | V::V_1_21 => 0x40,
            V::V_1_21_5 | V::V_1_21_6 | V::V_1_21_7 => 0x41,
            V::V_1_21_2 | V::V_1_21_4 => 0x42,
            V::V_1_21_9 | V::V_1_21_11 => 0x46,
            V::V_26_1 | V::V_26_2 => 0x48,
            V::V_26_3 => 0x49,
            V::V_26_4 | V::V_26_4_1 => PLAYER_POSITION.0,
            V::Unknown => return None,
        })
    }

    fn has_dismount_flag(version: JavaMinecraftVersion) -> bool {
        (JavaMinecraftVersion::V_1_17..=JavaMinecraftVersion::V_1_19_3).contains(&version)
    }

    #[must_use]
    pub const fn new(
        teleport_id: VarInt,
        position: Vector3<f64>,
        delta: Vector3<f64>,
        yaw: f32,
        pitch: f32,
        relatives: Vec<PositionFlag>,
    ) -> Self {
        Self {
            teleport_id,
            position,
            delta,
            yaw,
            pitch,
            relatives,
        }
    }
}

// TODO: Do we need a custom impl?
impl ClientPacket for CPlayerPosition {
    fn write_packet_data(
        &self,
        mut write: impl Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        if version >= &JavaMinecraftVersion::V_1_21_2 {
            // Reordered and added delta/int flags in 1.21.2
            write.write_var_int(&self.teleport_id)?;
            write.write_f64_be(self.position.x)?;
            write.write_f64_be(self.position.y)?;
            write.write_f64_be(self.position.z)?;
            write.write_f64_be(self.delta.x)?;
            write.write_f64_be(self.delta.y)?;
            write.write_f64_be(self.delta.z)?;
            write.write_f32_be(self.yaw)?;
            write.write_f32_be(self.pitch)?;
            write.write_i32_be(PositionFlag::get_bitfield(self.relatives.as_slice()))?;
        } else {
            write.write_f64_be(self.position.x)?;
            write.write_f64_be(self.position.y)?;
            write.write_f64_be(self.position.z)?;
            write.write_f32_be(self.yaw)?;
            write.write_f32_be(self.pitch)?;
            if version >= &JavaMinecraftVersion::V_1_8 {
                // Relative flags added in 1.8
                write.write_u8(PositionFlag::get_bitfield(self.relatives.as_slice()) as u8)?;
            } else {
                // 1.7.x: on_ground boolean
                write.write_bool(false)?;
            }
            if version >= &JavaMinecraftVersion::V_1_9 {
                // Teleport confirmation ID added in 1.9
                write.write_var_int(&self.teleport_id)?;
            }
            if Self::has_dismount_flag(*version) {
                write.write_bool(false)?;
            }
        }
        Ok(())
    }
}

impl<'a> ServerPacket<'a> for CPlayerPosition {
    fn read(
        read: &mut &'a [u8],
        version: &JavaMinecraftVersion,
    ) -> Result<Self, crate::ser::ReadingError> {
        if version >= &JavaMinecraftVersion::V_1_21_2 {
            let teleport_id = read.get_var_int()?;
            let x = read.get_f64_be()?;
            let y = read.get_f64_be()?;
            let z = read.get_f64_be()?;
            let dx = read.get_f64_be()?;
            let dy = read.get_f64_be()?;
            let dz = read.get_f64_be()?;
            let yaw = read.get_f32_be()?;
            let pitch = read.get_f32_be()?;
            let relatives_bits = read.get_i32_be()?;
            Ok(Self {
                teleport_id,
                position: Vector3::new(x, y, z),
                delta: Vector3::new(dx, dy, dz),
                yaw,
                pitch,
                relatives: PositionFlag::from_bitfield(relatives_bits),
            })
        } else {
            let x = read.get_f64_be()?;
            let y = read.get_f64_be()?;
            let z = read.get_f64_be()?;
            let yaw = read.get_f32_be()?;
            let pitch = read.get_f32_be()?;
            let relatives = if version >= &JavaMinecraftVersion::V_1_8 {
                let relatives_bits = i32::from(read.get_u8()?);
                PositionFlag::from_bitfield(relatives_bits)
            } else {
                let _on_ground = read.get_bool()?;
                Vec::new()
            };
            let teleport_id = if version >= &JavaMinecraftVersion::V_1_9 {
                read.get_var_int()?
            } else {
                VarInt(0)
            };
            if Self::has_dismount_flag(*version) {
                let _dismount = read.get_bool()?;
            }
            Ok(Self {
                teleport_id,
                position: Vector3::new(x, y, z),
                delta: Vector3::new(0.0, 0.0, 0.0),
                yaw,
                pitch,
                relatives,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_position_consumes_the_dismount_flag_only_on_versions_that_send_it()
    -> Result<(), Box<dyn std::error::Error>> {
        use JavaMinecraftVersion as Version;

        let position = Vector3::new(1.25, 64.0, -3.5);
        let id = VarInt(42);
        let packet = CPlayerPosition::new(
            id,
            position,
            Vector3::default(),
            90.0,
            0.0,
            vec![PositionFlag::YRot],
        );
        for (version, length) in [
            (Version::V_1_19_3, 35),
            (Version::V_1_19_4, 34),
            (Version::V_1_20_2, 34),
            (Version::V_1_20_3, 34),
            (Version::V_1_20_5, 34),
            (Version::V_1_21, 34),
            (Version::V_1_21_2, 61),
        ] {
            let mut data = Vec::new();
            packet.write_packet_data(&mut data, &version)?;
            assert_eq!(data.len(), length, "{version}");
            let mut input = data.as_slice();
            let decoded = CPlayerPosition::read(&mut input, &version)?;
            assert!(input.is_empty(), "{version}");
            assert_eq!(decoded.teleport_id, id);
            assert_eq!(decoded.position, position);
            assert!(matches!(decoded.relatives.as_slice(), [PositionFlag::YRot]));
        }
        Ok(())
    }
}
