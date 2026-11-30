use super::Stepped;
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
        on_ground: bool,
    ) -> Self {
        Self {
            entity_id,
            position,
            delta,
            yaw,
            pitch,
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

impl CEntityPositionSync {
    /// `steps` are the steps a 26.3 client takes to the position, none for a linear path.
    fn write(
        &self,
        mut write: impl std::io::Write,
        version: JavaMinecraftVersion,
        steps: &[(VarInt, Vector3<f64>)],
    ) -> Result<(), crate::ser::WritingError> {
        write.write_var_int(&self.entity_id)?;
        // Since 26.3 the position is a path: 0 is a linear one, just the end position, 1 a
        // stepped one, the position and the ticks of each step.
        if version >= JavaMinecraftVersion::V_26_3 && !steps.is_empty() {
            write.write_var_int(&VarInt(1))?;
            write.write_var_int(&VarInt(steps.len() as i32))?;
            for (ticks, position) in steps {
                write.write_f64_be(position.x)?;
                write.write_f64_be(position.y)?;
                write.write_f64_be(position.z)?;
                write.write_var_int(ticks)?;
            }
        } else {
            if version >= JavaMinecraftVersion::V_26_3 {
                write.write_var_int(&VarInt(0))?;
            }
            write.write_f64_be(self.position.x)?;
            write.write_f64_be(self.position.y)?;
            write.write_f64_be(self.position.z)?;
        }
        if version >= JavaMinecraftVersion::V_1_21_2 {
            // The delta was replaced by the path in 26.3.
            if version < JavaMinecraftVersion::V_26_3 {
                write.write_f64_be(self.delta.x)?;
                write.write_f64_be(self.delta.y)?;
                write.write_f64_be(self.delta.z)?;
            }
            write.write_f32_be(self.yaw)?;
            write.write_f32_be(self.pitch)?;
        } else {
            write.write_u8((self.yaw.rem_euclid(360.0) * 256.0 / 360.0).floor() as u8)?;
            write.write_u8((self.pitch.rem_euclid(360.0) * 256.0 / 360.0).floor() as u8)?;
        }
        write.write_bool(self.on_ground)?;
        Ok(())
    }
}

impl ClientPacket for CEntityPositionSync {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        self.write(write, *version, &[])
    }
}

impl ClientPacket for Stepped<CEntityPositionSync, Vector3<f64>> {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        self.packet.write(write, *version, &self.steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet() -> CEntityPositionSync {
        let position = Vector3::new(0.5, 100.0, -3.25);
        CEntityPositionSync::new(VarInt(9), position, Vector3::default(), 90.0, -45.0, true)
    }

    #[test]
    fn a_stepped_path_is_written_like_vanilla() {
        // Vanilla 26.3 `ClientboundEntityPositionSyncPacket.STREAM_CODEC`, a linear path, one
        // step of 2 ticks, and two steps: 1 tick down to y 65, then 2 ticks up to y 66.09116.
        let end = [
            0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0x40, 0x59, 0, 0, 0, 0, 0, 0, 0xc0, 0x0a, 0, 0, 0, 0, 0,
            0,
        ];
        let rest = [0x42, 0xb4, 0x00, 0x00, 0xc2, 0x34, 0x00, 0x00, 0x01];
        let linear = [&[0x09, 0x00][..], &end, &rest].concat();
        let one_step = [&[0x09, 0x01, 0x01][..], &end, &[0x02], &rest].concat();
        let version = JavaMinecraftVersion::V_26_3;
        let mut buf = Vec::new();
        packet().write_packet_data(&mut buf, &version).unwrap();
        assert_eq!(buf, linear);
        let mut buf = Vec::new();
        let step = Stepped {
            packet: packet(),
            steps: vec![(VarInt(2), packet().position)],
        };
        step.write_packet_data(&mut buf, &version).unwrap();
        assert_eq!(buf, one_step);

        let bottom = Vector3::new(0.5, 65.0, 0.5);
        let top = Vector3::new(0.5, 66.09116, 0.5);
        let bounce =
            CEntityPositionSync::new(VarInt(9), top, Vector3::default(), 90.0, -45.0, false);
        let mut buf = Vec::new();
        Stepped {
            packet: bounce,
            steps: vec![(VarInt(1), bottom), (VarInt(2), top)],
        }
        .write_packet_data(&mut buf, &version)
        .unwrap();
        let vanilla = [
            &[0x09, 0x01, 0x02][..],
            &[
                0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0x40, 0x50, 0x40, 0, 0, 0, 0, 0,
            ],
            &[0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0x01],
            &[
                0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0x40, 0x50, 0x85, 0xd5, 0x90, 0xc0, 0xad, 0x04,
            ],
            &[0x3f, 0xe0, 0, 0, 0, 0, 0, 0, 0x02],
            &[0x42, 0xb4, 0x00, 0x00, 0xc2, 0x34, 0x00, 0x00, 0x00],
        ]
        .concat();
        assert_eq!(buf, vanilla);
    }

    #[test]
    fn older_versions_get_a_stepped_path_as_its_position() {
        for version in [JavaMinecraftVersion::V_1_21_11, JavaMinecraftVersion::V_1_8] {
            let (mut linear, mut stepped) = (Vec::new(), Vec::new());
            packet().write_packet_data(&mut linear, &version).unwrap();
            let step = Stepped {
                packet: packet(),
                steps: vec![
                    (VarInt(1), Vector3::new(0.5, 99.0, -3.25)),
                    (VarInt(2), packet().position),
                ],
            };
            step.write_packet_data(&mut stepped, &version).unwrap();
            assert_eq!(stepped, linear);
        }
    }
}
