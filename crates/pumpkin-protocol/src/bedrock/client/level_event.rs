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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Packet;
    use pumpkin_nbt::{NbtCompound, deserializer::NbtReadHelperBedrock};
    use pumpkin_util::math::position::BlockPos;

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
