// Last verified for v2259

use std::io::{Error, ErrorKind, Read};

use pumpkin_macros::packet;

use crate::{codec::var_long::VarLong, serial::PacketRead};

/// The client's movement prediction state, sent after server-authoritative movement corrections.
#[derive(Debug, PartialEq, PacketRead)]
#[packet(322)]
pub struct SClientMovementPredictionSync {
    pub actor_flags: ActorFlags,
    pub bounding_box_scale: f32,
    pub bounding_box_width: f32,
    pub bounding_box_height: f32,
    pub movement_speed: f32,
    pub underwater_movement_speed: f32,
    pub lava_movement_speed: f32,
    pub jump_strength: f32,
    pub health: f32,
    pub hunger: f32,
    pub friction_modifier: f32,
    pub bounciness: f32,
    pub air_drag_modifier: f32,
    pub actor_unique_id: VarLong,
    pub is_flying: bool,
}

/// The flags of `entity_data_flag`, 64 per element.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ActorFlags {
    pub bits: [u64; 3],
}

impl PacketRead for ActorFlags {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let mut flags = Self::default();
        for index in (0..u64::BITS as usize * 3).step_by(7) {
            let byte = u8::read(reader)?;
            for bit in (0..7).filter(|bit| byte & (1 << bit) != 0) {
                let flag: usize = index + bit;
                let word = flags.bits.get_mut(flag / 64).ok_or_else(too_many_flags)?;
                *word |= 1 << (flag % 64);
            }
            if byte & 0x80 == 0 {
                return Ok(flags);
            }
        }
        Err(too_many_flags())
    }
}

fn too_many_flags() -> Error {
    Error::new(ErrorKind::InvalidData, "too many actor flags")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_flags_across_words() {
        // Flag 0, then flag 64 (byte 9, bit 1).
        let mut bytes = vec![0x81];
        bytes.extend([0x80; 8]);
        bytes.push(0x02);
        let mut reader = bytes.as_slice();
        let flags = ActorFlags::read(&mut reader).unwrap();
        assert!(reader.is_empty());
        assert_eq!(flags.bits, [1, 1, 0]);
    }

    #[test]
    fn rejects_endless_flags() {
        assert!(ActorFlags::read(&mut [0xff; 64].as_slice()).is_err());
    }
}
