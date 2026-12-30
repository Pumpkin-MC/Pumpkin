use crate::ClientPacket;
use crate::VarInt;
use crate::packet::MultiVersionJavaPacket;
use crate::ser::NetworkWriteExt;
use pumpkin_data::packet::clientbound::play::{ENTITY_POSITION_SYNC, TELEPORT_ENTITY};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::version::JavaMinecraftVersion;

/// Updates the exact position, rotation, and velocity of an entity.
///
/// This packet is used for server-side authority over entity movement.
/// In the latest protocol versions, this replaces several older "Relative Move"
/// packets to provide more precise synchronization and reduce "rubber-banding."
///
/// Note: This packet must NOT be used for the player receiving the packet or
/// any entity the player is currently riding.
pub struct CEntityPositionSync {
    /// The Entity ID of the entity being moved.
    pub entity_id: VarInt,
    /// The absolute position of the entity in the world.
    pub position: Vector3<f64>,
    /// The current velocity (delta) of the entity, used by the client
    /// for smooth interpolation.
    pub delta: Vector3<f64>,
    /// The absolute yaw (horizontal rotation) in degrees.
    pub yaw: f32,
    /// The absolute pitch (vertical rotation) in degrees.
    pub pitch: f32,
    /// The absolute head yaw in degrees.
    pub head_yaw: f32,
    /// Whether the entity is currently touching the ground.
    pub on_ground: bool,
}

impl CEntityPositionSync {
    #[must_use]
    pub const fn new(
        entity_id: VarInt,
        position: Vector3<f64>,
        delta: Vector3<f64>,
        yaw: f32,
        pitch: f32,
        head_yaw: f32,
        on_ground: bool,
    ) -> Self {
        Self {
            entity_id,
            position,
            delta,
            yaw,
            pitch,
            head_yaw,
            on_ground,
        }
    }
}

impl MultiVersionJavaPacket for CEntityPositionSync {
    fn to_id(version: JavaMinecraftVersion) -> i32 {
        if version >= JavaMinecraftVersion::V_1_21_2 {
            ENTITY_POSITION_SYNC.to_id(version)
        } else {
            TELEPORT_ENTITY.to_id(version)
        }
    }
}

impl ClientPacket for CEntityPositionSync {
    fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        if *version < JavaMinecraftVersion::V_1_8 {
            write.write_i32_be(self.entity_id.0)?;
        } else {
            write.write_var_int(&self.entity_id)?;
        }
        // Since 26.3 the position is a path. 0 is a linear path, which is just the end position.
        if version >= &JavaMinecraftVersion::V_26_3 {
            write.write_var_int(&VarInt(0))?;
        }
        for coordinate in [self.position.x, self.position.y, self.position.z] {
            if *version < JavaMinecraftVersion::V_1_9 {
                write.write_i32_be((coordinate * 32.0).floor() as i32)?;
            } else {
                write.write_f64_be(coordinate)?;
            }
        }
        if version >= &JavaMinecraftVersion::V_1_21_2 {
            // The delta was replaced by the path in 26.3.
            if version < &JavaMinecraftVersion::V_26_3 {
                write.write_f64_be(self.delta.x)?;
                write.write_f64_be(self.delta.y)?;
                write.write_f64_be(self.delta.z)?;
            }
            write.write_f32_be(self.yaw)?;
            write.write_f32_be(self.pitch)?;
            if version >= &JavaMinecraftVersion::V_26_4 {
                write.write_f32_be(self.head_yaw)?;
            }
        } else {
            write.write_u8((self.yaw.rem_euclid(360.0) * 256.0 / 360.0).floor() as u8)?;
            write.write_u8((self.pitch.rem_euclid(360.0) * 256.0 / 360.0).floor() as u8)?;
        }
        if *version >= JavaMinecraftVersion::V_1_8 {
            write.write_bool(self.on_ground)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_position_encodes_the_historical_teleport_layouts()
    -> Result<(), crate::ser::WritingError> {
        let packet = CEntityPositionSync::new(
            VarInt(300),
            Vector3::new(1.25, -0.01, -2.5),
            Vector3::default(),
            90.0,
            0.0,
            90.0,
            true,
        );
        let fixed_coordinates = [0, 0, 0, 40, 255, 255, 255, 255, 255, 255, 255, 176];
        let angles = [64, 0];
        let mut wire = Vec::new();
        packet.write_packet_data(&mut wire, &JavaMinecraftVersion::V_1_7_6)?;
        assert_eq!(
            wire,
            [[0, 0, 1, 44].as_slice(), &fixed_coordinates, &angles].concat()
        );

        wire.clear();
        packet.write_packet_data(&mut wire, &JavaMinecraftVersion::V_1_8)?;
        assert_eq!(
            wire,
            [[172, 2].as_slice(), &fixed_coordinates, &angles, &[1]].concat()
        );

        wire.clear();
        packet.write_packet_data(&mut wire, &JavaMinecraftVersion::V_1_9)?;
        let coordinates = [
            1.25f64.to_be_bytes(),
            (-0.01f64).to_be_bytes(),
            (-2.5f64).to_be_bytes(),
        ];
        assert_eq!(
            wire,
            [
                [172, 2].as_slice(),
                coordinates.as_flattened(),
                &angles,
                &[1]
            ]
            .concat()
        );
        Ok(())
    }
}
