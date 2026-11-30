use pumpkin_data::packet::clientbound::play::MOVE_ENTITY_POS_ROT;
use pumpkin_macros::java_packet;
use pumpkin_util::{math::vector3::Vector3, version::JavaMinecraftVersion};

use super::Stepped;
use super::stepped::{read_steps, write_move_delta};
use crate::{
    ClientPacket, ServerPacket, VarInt,
    ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError},
};

#[java_packet(MOVE_ENTITY_POS_ROT)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CUpdateEntityPosRot {
    pub entity_id: VarInt,
    pub delta: Vector3<i16>,
    pub yaw: u8,
    pub pitch: u8,
    pub on_ground: bool,
}

impl CUpdateEntityPosRot {
    #[must_use]
    pub const fn new(
        entity_id: VarInt,
        delta: Vector3<i16>,
        yaw: u8,
        pitch: u8,
        on_ground: bool,
    ) -> Self {
        Self {
            entity_id,
            delta,
            yaw,
            pitch,
            on_ground,
        }
    }
}

impl CUpdateEntityPosRot {
    /// `steps` are the steps a 26.3 client takes for the delta, none for a linear delta.
    fn write(
        &self,
        mut write: impl std::io::Write,
        version: JavaMinecraftVersion,
        steps: &[(VarInt, Vector3<i16>)],
    ) -> Result<(), WritingError> {
        if version <= JavaMinecraftVersion::V_1_7_6 {
            write.write_i32_be(self.entity_id.0)?;
        } else {
            write.write_var_int(&self.entity_id)?;
        }
        // Since 26.3 the on ground flag and the delta step count are packed into a var int in
        // front of the delta, 0 steps being a single linear delta.
        if version >= JavaMinecraftVersion::V_26_3 {
            write_move_delta(&mut write, self.on_ground, self.delta, steps)?;
        } else if version >= JavaMinecraftVersion::V_1_9 {
            write.write_i16_be(self.delta.x)?;
            write.write_i16_be(self.delta.y)?;
            write.write_i16_be(self.delta.z)?;
        } else {
            write.write_i8((self.delta.x / 128) as i8)?;
            write.write_i8((self.delta.y / 128) as i8)?;
            write.write_i8((self.delta.z / 128) as i8)?;
        }
        write.write_u8(self.yaw)?;
        write.write_u8(self.pitch)?;
        if version >= JavaMinecraftVersion::V_1_8 && version < JavaMinecraftVersion::V_26_3 {
            write.write_bool(self.on_ground)?;
        }
        Ok(())
    }
}

impl ClientPacket for CUpdateEntityPosRot {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.write(write, *version, &[])
    }
}

impl ClientPacket for Stepped<CUpdateEntityPosRot, Vector3<i16>> {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.packet.write(write, *version, &self.steps)
    }
}

impl<'a> ServerPacket<'a> for CUpdateEntityPosRot {
    fn read(bytebuf: &mut &'a [u8], version: &JavaMinecraftVersion) -> Result<Self, ReadingError> {
        let entity_id = if *version <= JavaMinecraftVersion::V_1_7_6 {
            VarInt(bytebuf.get_i32_be()?)
        } else {
            bytebuf.get_var_int()?
        };
        // Mirrors the packed on ground flag and delta step count written since 26.3. Stepped
        // deltas are read as the move of all their steps, which is what a linear delta holds.
        let mut steps = 0;
        let packed_on_ground = if *version >= JavaMinecraftVersion::V_26_3 {
            let properties = bytebuf.get_var_int()?.0;
            // Vanilla `unpackStepCount`.
            steps = (properties as u32 >> 1) as usize;
            Some(properties & 1 != 0)
        } else {
            None
        };
        let delta = if steps > 0 {
            read_steps(bytebuf, steps)?
        } else if *version >= JavaMinecraftVersion::V_1_9 {
            Vector3::new(
                bytebuf.get_i16_be()?,
                bytebuf.get_i16_be()?,
                bytebuf.get_i16_be()?,
            )
        } else {
            Vector3::new(
                i16::from(bytebuf.get_i8()?) * 128,
                i16::from(bytebuf.get_i8()?) * 128,
                i16::from(bytebuf.get_i8()?) * 128,
            )
        };
        let yaw = bytebuf.get_u8()?;
        let pitch = bytebuf.get_u8()?;
        let on_ground = if let Some(on_ground) = packed_on_ground {
            on_ground
        } else if *version >= JavaMinecraftVersion::V_1_8 {
            bytebuf.get_bool()?
        } else {
            false
        };
        Ok(Self {
            entity_id,
            delta,
            yaw,
            pitch,
            on_ground,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(version: JavaMinecraftVersion) {
        let packet =
            CUpdateEntityPosRot::new(VarInt(9), Vector3::new(4096, -128, 256), 64, 200, true);
        let mut buf = Vec::new();
        packet.write_packet_data(&mut buf, &version).unwrap();
        let read = CUpdateEntityPosRot::read(&mut buf.as_slice(), &version).unwrap();
        assert_eq!(read, packet);
    }

    #[test]
    fn round_trips_at_26_3() {
        round_trip(JavaMinecraftVersion::V_26_3);
    }

    #[test]
    fn round_trips_before_26_3() {
        round_trip(JavaMinecraftVersion::V_1_21_11);
    }

    #[test]
    fn round_trips_before_1_9() {
        round_trip(JavaMinecraftVersion::V_1_8);
    }

    #[test]
    fn a_stepped_delta_is_written_like_vanilla() {
        // Vanilla 26.3 `ClientboundMoveEntityPacket.PosRot.STREAM_CODEC` for the same packets.
        let packet =
            |delta, on_ground| CUpdateEntityPosRot::new(VarInt(9), delta, 64, 200, on_ground);
        let cases = [
            (
                packet(Vector3::new(4096, -128, 256), true),
                vec![(VarInt(2), Vector3::new(4096, -128, 256))],
                &[
                    0x09, 0x03, 0x02, 0x10, 0x00, 0xff, 0x80, 0x01, 0x00, 0x40, 0xc8,
                ][..],
            ),
            (
                packet(Vector3::new(819, 0, 0), false),
                vec![(VarInt(1), Vector3::new(819, 0, 0))],
                &[
                    0x09, 0x02, 0x01, 0x03, 0x33, 0x00, 0x00, 0x00, 0x00, 0x40, 0xc8,
                ],
            ),
            (
                packet(Vector3::new(0, 3217, 0), false),
                vec![
                    (VarInt(1), Vector3::new(0, -1253, 0)),
                    (VarInt(2), Vector3::new(0, 4470, 0)),
                ],
                &[
                    0x09, 0x04, 0x01, 0x00, 0x00, 0xfb, 0x1b, 0x00, 0x00, 0x02, 0x00, 0x00, 0x11,
                    0x76, 0x00, 0x00, 0x40, 0xc8,
                ],
            ),
        ];
        for (packet, steps, vanilla) in cases {
            let mut buf = Vec::new();
            Stepped {
                packet: packet.clone(),
                steps: steps.clone(),
            }
            .write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_3)
            .unwrap();
            assert_eq!(buf, vanilla);
            // A stepped delta reads as the move of its steps, older versions get that move.
            let read =
                CUpdateEntityPosRot::read(&mut buf.as_slice(), &JavaMinecraftVersion::V_26_3);
            assert_eq!(read.unwrap(), packet);
            let (mut linear, mut stepped) = (Vec::new(), Vec::new());
            let version = JavaMinecraftVersion::V_1_21_11;
            packet.write_packet_data(&mut linear, &version).unwrap();
            Stepped { packet, steps }
                .write_packet_data(&mut stepped, &version)
                .unwrap();
            assert_eq!(stepped, linear);
        }
    }
}
