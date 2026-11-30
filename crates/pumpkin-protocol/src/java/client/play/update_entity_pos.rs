use pumpkin_data::packet::clientbound::play::MOVE_ENTITY_POS;
use pumpkin_macros::java_packet;
use pumpkin_util::math::vector3::Vector3;

use super::Stepped;
use super::stepped::{read_steps, write_move_delta};
use crate::{
    ClientPacket, ServerPacket, VarInt,
    ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError},
};
use pumpkin_util::version::JavaMinecraftVersion;

#[java_packet(MOVE_ENTITY_POS)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CUpdateEntityPos {
    pub entity_id: VarInt,
    pub delta: Vector3<i16>,
    pub on_ground: bool,
}

impl CUpdateEntityPos {
    #[must_use]
    pub const fn new(entity_id: VarInt, delta: Vector3<i16>, on_ground: bool) -> Self {
        Self {
            entity_id,
            delta,
            on_ground,
        }
    }
}

impl CUpdateEntityPos {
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
        if version >= JavaMinecraftVersion::V_1_8 && version < JavaMinecraftVersion::V_26_3 {
            write.write_bool(self.on_ground)?;
        }
        Ok(())
    }
}

impl ClientPacket for CUpdateEntityPos {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.write(write, *version, &[])
    }
}

impl ClientPacket for Stepped<CUpdateEntityPos, Vector3<i16>> {
    fn write_packet_data(
        &self,
        write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), WritingError> {
        self.packet.write(write, *version, &self.steps)
    }
}

impl<'a> ServerPacket<'a> for CUpdateEntityPos {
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
            on_ground,
        })
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_util::version::JavaMinecraftVersion;

    use super::*;

    fn round_trip(version: JavaMinecraftVersion) {
        let packet = CUpdateEntityPos::new(VarInt(9), Vector3::new(4096, -128, 256), true);
        let mut buf = Vec::new();
        packet.write_packet_data(&mut buf, &version).unwrap();
        let read = CUpdateEntityPos::read(&mut buf.as_slice(), &version).unwrap();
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
        // Vanilla 26.3 `ClientboundMoveEntityPacket.Pos.STREAM_CODEC` for the same packets.
        let one_step = |entity_id, delta, on_ground, ticks| Stepped {
            packet: CUpdateEntityPos::new(VarInt(entity_id), delta, on_ground),
            steps: vec![(VarInt(ticks), delta)],
        };
        let delta = Vector3::new(4096, -128, 256);
        let two_steps = Stepped {
            packet: CUpdateEntityPos::new(VarInt(9), Vector3::new(300, 10, -100), true),
            steps: vec![
                (VarInt(1), Vector3::new(100, 0, -50)),
                (VarInt(1), Vector3::new(200, 10, -50)),
            ],
        };
        let cases = [
            (
                one_step(9, delta, true, 2),
                &[0x09, 0x03, 0x02, 0x10, 0x00, 0xff, 0x80, 0x01, 0x00][..],
            ),
            (
                one_step(9, delta, false, 2),
                &[0x09, 0x02, 0x02, 0x10, 0x00, 0xff, 0x80, 0x01, 0x00],
            ),
            (
                one_step(300, Vector3::new(-1, 32767, -32768), true, 300),
                &[
                    0xac, 0x02, 0x03, 0xac, 0x02, 0xff, 0xff, 0x7f, 0xff, 0x80, 0x00,
                ],
            ),
            (
                two_steps,
                &[
                    0x09, 0x05, 0x01, 0x00, 0x64, 0x00, 0x00, 0xff, 0xce, 0x01, 0x00, 0xc8, 0x00,
                    0x0a, 0xff, 0xce,
                ],
            ),
        ];
        for (packet, vanilla) in cases {
            let mut buf = Vec::new();
            packet
                .write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_3)
                .unwrap();
            assert_eq!(buf, vanilla);
        }
        let mut buf = Vec::new();
        CUpdateEntityPos::new(VarInt(9), delta, true)
            .write_packet_data(&mut buf, &JavaMinecraftVersion::V_26_3)
            .unwrap();
        assert_eq!(buf, [0x09, 0x01, 0x10, 0x00, 0xff, 0x80, 0x01, 0x00]);
    }

    #[test]
    fn older_versions_get_a_stepped_delta_as_one_delta() {
        let packet = CUpdateEntityPos::new(VarInt(9), Vector3::new(4096, -128, 256), true);
        for version in [JavaMinecraftVersion::V_1_21_11, JavaMinecraftVersion::V_1_8] {
            let (mut linear, mut stepped) = (Vec::new(), Vec::new());
            packet.write_packet_data(&mut linear, &version).unwrap();
            Stepped {
                packet: packet.clone(),
                steps: vec![
                    (VarInt(1), Vector3::new(4000, -128, 0)),
                    (VarInt(2), Vector3::new(96, 0, 256)),
                ],
            }
            .write_packet_data(&mut stepped, &version)
            .unwrap();
            assert_eq!(stepped, linear);
        }
    }

    #[test]
    fn a_stepped_delta_reads_as_the_move_of_its_steps() {
        // Vanilla 26.3 bytes of two steps, (100, 0, -50) and (200, 10, -50), on the ground.
        let vanilla = [
            0x09, 0x05, 0x01, 0x00, 0x64, 0x00, 0x00, 0xff, 0xce, 0x01, 0x00, 0xc8, 0x00, 0x0a,
            0xff, 0xce,
        ];
        let read =
            CUpdateEntityPos::read(&mut &vanilla[..], &JavaMinecraftVersion::V_26_3).unwrap();
        assert_eq!(
            read,
            CUpdateEntityPos::new(VarInt(9), Vector3::new(300, 10, -100), true)
        );
    }

    #[test]
    fn steps_that_pass_a_short_on_the_way_read_as_their_move() {
        // Vanilla `VecDelta.Stepped.tryEncode` bounds each step, not their running sum.
        let mut bytes = Vec::new();
        bytes.write_var_int(&VarInt(9)).unwrap();
        bytes.write_var_int(&VarInt(3 << 1)).unwrap();
        for x in [i16::MAX, i16::MAX, i16::MIN] {
            bytes.write_var_int(&VarInt(1)).unwrap();
            bytes.write_i16_be(x).unwrap();
            bytes.write_i16_be(0).unwrap();
            bytes.write_i16_be(0).unwrap();
        }
        let read = CUpdateEntityPos::read(&mut bytes.as_slice(), &JavaMinecraftVersion::V_26_3);
        let moved = Vector3::new(i16::MAX - 1, 0, 0);
        assert_eq!(
            read.unwrap(),
            CUpdateEntityPos::new(VarInt(9), moved, false)
        );
    }

    #[test]
    fn steps_that_do_not_fit_are_rejected() {
        // More steps than the packet holds, and steps that add up to more than one delta.
        let mut short = Vec::new();
        short.write_var_int(&VarInt(9)).unwrap();
        short.write_var_int(&VarInt(30 << 1)).unwrap();
        short.write_var_int(&VarInt(1)).unwrap();
        short.write_i16_be(1).unwrap();
        short.write_i16_be(2).unwrap();
        short.write_i16_be(3).unwrap();
        let mut long = Vec::new();
        long.write_var_int(&VarInt(9)).unwrap();
        long.write_var_int(&VarInt(2 << 1)).unwrap();
        for _ in 0..2 {
            long.write_var_int(&VarInt(1)).unwrap();
            long.write_i16_be(i16::MAX).unwrap();
            long.write_i16_be(0).unwrap();
            long.write_i16_be(0).unwrap();
        }
        for bytes in [short, long] {
            let read = CUpdateEntityPos::read(&mut bytes.as_slice(), &JavaMinecraftVersion::V_26_3);
            assert!(read.is_err());
        }
    }
}
