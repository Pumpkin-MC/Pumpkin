use pumpkin_macros::TryFromRepr;

use crate::serial::{PacketRead, PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, PacketRead, TryFromRepr)]
#[repr(u8)]
pub enum BossBarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    RebeccaPurple,
    White,
}

impl From<BossBarColor> for u8 {
    fn from(value: BossBarColor) -> Self {
        value as Self
    }
}
