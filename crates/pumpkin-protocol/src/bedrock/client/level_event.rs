// Last verified for v2169

use pumpkin_macros::packet;
use pumpkin_util::math::vector3::Vector3;

use crate::{
    codec::var_int::VarInt,
    serial::{PacketRead, PacketWrite},
};

/// Broadcasts visual or auditory level-wide events, such as particles or block breaking.
#[derive(PacketRead, PacketWrite)]
#[packet(25)]
pub struct CLevelEvent {
    /// Identifier corresponding to the specific level event action.
    pub event_id: VarInt,
    /// World coordinates where the event originates or particle effect is centered.
    pub position: Vector3<f32>,
    /// Type-specific auxiliary parameter associated with the event (e.g. block runtime ID).
    pub data: VarInt,
}

/// Identifiers for common level-wide events and particle effects.
#[repr(i32)]
pub enum LevelEvent {
    // There are hundreds of these, adding only what we need for now
    /// Plays the block interaction click.
    SoundClick = 1000,
    /// Emits directional smoke at the target position.
    ParticlesShoot = 2000,
    /// Plays amethyst resonance with the pitch in thousandths.
    SoundAmethystResonate = 1067,
    /// Emits block break particles at the target position.
    ParticlesDestroyBlock = 2001,
    /// Bedrock particle events combine the legacy particle mask and particle type.
    ParticlesCreakingCrumble = 0x4000 | 0x5e,
    /// Initiates a block cracking animation.
    BlockStartBreak = 3600,
    /// Cancels or completes a block cracking animation.
    BlockStopBreak = 3601,
    /// Advances the crack stage of a block cracking animation.
    BlockUpdateBreak = 3602,
}

/// Bedrock's `LevelEventGeneric` payload for particles between a Creaking and its heart.
#[packet(124)]
pub struct CCreakingHeartTrail {
    pub creaking: Vector3<f32>,
    pub heart: pumpkin_util::math::position::BlockPos,
    pub creaking_amount: i32,
    pub heart_amount: i32,
}

impl PacketWrite for CCreakingHeartTrail {
    fn write<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        use pumpkin_nbt::{NbtCompound, serializer::NbtWriteHelperBedrock};

        const CREAKING_HEART_TRAIL: VarInt = VarInt(9816);
        CREAKING_HEART_TRAIL.write(writer)?;
        let mut data = NbtCompound::new();
        data.put_float("CreakingX", self.creaking.x);
        data.put_float("CreakingY", self.creaking.y);
        data.put_float("CreakingZ", self.creaking.z);
        data.put_float("HeartX", self.heart.0.x as f32);
        data.put_float("HeartY", self.heart.0.y as f32);
        data.put_float("HeartZ", self.heart.0.z as f32);
        data.put_int("CreakingAmount", self.creaking_amount);
        data.put_int("HeartAmount", self.heart_amount);
        // LevelEventGeneric writes the entries directly, without a root tag or name.
        data.serialize_content(&mut NbtWriteHelperBedrock::new(writer))
            .map_err(std::io::Error::other)
    }
}

/// A single point on the Bedrock Warden's sonic boom trail.
#[packet(124)]
pub struct CSonicExplosion(pub Vector3<f32>);

impl PacketWrite for CSonicExplosion {
    fn write<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        use pumpkin_nbt::{NbtCompound, serializer::NbtWriteHelperBedrock};
        const SONIC_EXPLOSION: VarInt = VarInt(2039);
        SONIC_EXPLOSION.write(writer)?;
        let mut data = NbtCompound::new();
        data.put_float("x", self.0.x);
        data.put_float("y", self.0.y);
        data.put_float("z", self.0.z);
        data.serialize_content(&mut NbtWriteHelperBedrock::new(writer))
            .map_err(std::io::Error::other)
    }
}

#[derive(Clone, Copy)]
pub enum VibrationTarget {
    Position(Vector3<f32>),
    Actor { unique_id: i64, attachment: i32 },
}

/// Bedrock's `LevelEventGeneric` for a vibration travelling to a block or actor.
#[packet(124)]
pub struct CVibrationSignal {
    pub origin: Vector3<f32>,
    pub target: VibrationTarget,
    pub travel_ticks: i32,
}

impl CVibrationSignal {
    pub const EVENT_ID: VarInt = VarInt(2027);

    /// Reads the destination of a `LevelEventGeneric` vibration, excluding the packet ID.
    #[must_use]
    pub fn actor_target(mut payload: &[u8]) -> Option<i64> {
        use crate::serial::PacketRead;
        use pumpkin_nbt::{NbtCompound, deserializer::NbtReadHelperBedrock};

        if VarInt::read(&mut payload).ok()? != Self::EVENT_ID {
            return None;
        }
        let mut input = std::io::Cursor::new(payload);
        let data =
            NbtCompound::deserialize_content(&mut NbtReadHelperBedrock::new(&mut input)).ok()?;
        let target = data.get_compound("target")?;
        if target.get_string("type")? != "actor" {
            return None;
        }
        target.get_long("uniqueID")
    }
}

impl PacketWrite for CVibrationSignal {
    fn write<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        use pumpkin_nbt::{NbtCompound, serializer::NbtWriteHelperBedrock};

        Self::EVENT_ID.write(writer)?;
        let mut data = NbtCompound::new();
        let point = |position: Vector3<f32>| {
            let mut point = NbtCompound::new();
            point.put_string("type", "vec3".to_owned());
            point.put_float("x", position.x);
            point.put_float("y", position.y);
            point.put_float("z", position.z);
            point
        };
        data.put_compound("origin", point(self.origin));
        let target = match self.target {
            VibrationTarget::Position(position) => point(position),
            VibrationTarget::Actor {
                unique_id,
                attachment,
            } => {
                let mut actor = NbtCompound::new();
                actor.put_string("type", "actor".to_owned());
                actor.put_long("uniqueID", unique_id);
                actor.put_int("attachPos", attachment);
                actor
            }
        };
        data.put_compound("target", target);
        data.put_float("speed", 20.0);
        data.put_float("timeToLive", self.travel_ticks as f32 / 20.0);
        data.serialize_content(&mut NbtWriteHelperBedrock::new(writer))
            .map_err(std::io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Packet;
    use pumpkin_nbt::{NbtCompound, deserializer::NbtReadHelperBedrock};
    use pumpkin_util::math::position::BlockPos;

    #[test]
    fn vibration_signal_uses_position_compounds_and_seconds() {
        assert_eq!(CVibrationSignal::PACKET_ID, 124);
        let packet = CVibrationSignal {
            origin: Vector3::new(-1.25, 68.5, 2.75),
            target: VibrationTarget::Position(Vector3::new(4.5, 65.5, -2.5)),
            travel_ticks: 8,
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();
        assert_eq!(&bytes[..2], &[0xd6, 0x1f]);
        let mut input = std::io::Cursor::new(&bytes[2..]);
        let data =
            NbtCompound::deserialize_content(&mut NbtReadHelperBedrock::new(&mut input)).unwrap();
        assert_eq!(input.position() as usize, bytes.len() - 2);
        for (name, expected) in [
            ("origin", packet.origin),
            ("target", Vector3::new(4.5, 65.5, -2.5)),
        ] {
            let point = data.get_compound(name).unwrap();
            assert_eq!(point.get_string("type"), Some("vec3"));
            assert_eq!(point.get_float("x"), Some(expected.x));
            assert_eq!(point.get_float("y"), Some(expected.y));
            assert_eq!(point.get_float("z"), Some(expected.z));
        }
        assert_eq!(data.get_float("speed"), Some(20.0));
        assert_eq!(data.get_float("timeToLive"), Some(0.4));
    }

    #[test]
    fn sonic_explosion_sends_one_position_in_bare_network_nbt() {
        let mut bytes = Vec::new();
        CSonicExplosion(Vector3::new(-1.25, 68.5, 2.75))
            .write(&mut bytes)
            .unwrap();
        assert_eq!(&bytes[..2], &[0xee, 0x1f]);
        let mut input = std::io::Cursor::new(&bytes[2..]);
        let data =
            NbtCompound::deserialize_content(&mut NbtReadHelperBedrock::new(&mut input)).unwrap();
        assert_eq!(input.position() as usize, bytes.len() - 2);
        assert_eq!(data.get_float("x"), Some(-1.25));
        assert_eq!(data.get_float("y"), Some(68.5));
        assert_eq!(data.get_float("z"), Some(2.75));
    }

    #[test]
    fn vibration_signal_preserves_signed_actor_id_and_attachment() {
        let id = -4_294_967_297;
        let packet = CVibrationSignal {
            origin: Vector3::new(1.5, 62.5, -3.5),
            target: VibrationTarget::Actor {
                unique_id: id,
                attachment: 3,
            },
            travel_ticks: 6,
        };
        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();
        assert_eq!(&bytes[..2], &[0xd6, 0x1f]);
        let mut input = std::io::Cursor::new(&bytes[2..]);
        let data =
            NbtCompound::deserialize_content(&mut NbtReadHelperBedrock::new(&mut input)).unwrap();
        assert_eq!(input.position() as usize, bytes.len() - 2);
        let target = data.get_compound("target").unwrap();
        assert_eq!(target.get_string("type"), Some("actor"));
        assert_eq!(target.get_long("uniqueID"), Some(id));
        assert_eq!(target.get_int("attachPos"), Some(3));
        assert_eq!(data.get_float("speed"), Some(20.0));
        assert_eq!(data.get_float("timeToLive"), Some(0.3));
    }

    #[test]
    fn creaking_heart_trail_uses_bare_network_nbt() {
        assert_eq!(CCreakingHeartTrail::PACKET_ID, 124);
        for (creaking_amount, heart_amount) in [(0, 20), (1, 1)] {
            let packet = CCreakingHeartTrail {
                creaking: Vector3::new(1.25, 68.5, -12.75),
                heart: BlockPos::new(-3, 64, 5),
                creaking_amount,
                heart_amount,
            };
            let mut bytes = Vec::new();
            packet.write(&mut bytes).unwrap();
            assert_eq!(&bytes[..3], &[0xb0, 0x99, 0x01]);
            let mut input = std::io::Cursor::new(&bytes[3..]);
            let data = NbtCompound::deserialize_content(&mut NbtReadHelperBedrock::new(&mut input))
                .unwrap();
            assert_eq!(input.position() as usize, bytes.len() - 3);
            assert_eq!(data.get_float("CreakingX"), Some(1.25));
            assert_eq!(data.get_float("CreakingY"), Some(68.5));
            assert_eq!(data.get_float("CreakingZ"), Some(-12.75));
            assert_eq!(data.get_float("HeartX"), Some(-3.0));
            assert_eq!(data.get_float("HeartY"), Some(64.0));
            assert_eq!(data.get_float("HeartZ"), Some(5.0));
            assert_eq!(data.get_int("CreakingAmount"), Some(creaking_amount));
            assert_eq!(data.get_int("HeartAmount"), Some(heart_amount));
        }
    }

    #[test]
    fn dispenser_click_and_smoke_preserve_the_event_payload() -> std::io::Result<()> {
        let position = Vector3::new(8.5, 65.5, -2.5);
        for (event, id, data) in [
            (LevelEvent::SoundClick, 1000, 0),
            (LevelEvent::ParticlesShoot, 2000, 4),
        ] {
            let packet = CLevelEvent {
                event_id: VarInt(event as i32),
                position,
                data: VarInt(data),
            };
            let mut bytes = Vec::new();
            packet.write(&mut bytes)?;
            let mut payload = bytes.as_slice();
            let decoded = CLevelEvent::read(&mut payload)?;
            assert_eq!(decoded.event_id.0, id);
            assert_eq!(decoded.position, position);
            assert_eq!(decoded.data.0, data);
            assert!(payload.is_empty());
        }
        Ok(())
    }
}
