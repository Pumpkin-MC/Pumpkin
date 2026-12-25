use pumpkin_macros::TryFromRepr;

use crate::serial::{PacketRead, PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, PacketRead, TryFromRepr)]
#[repr(u8)]
pub enum BossBarOverlay {
    Progress,
    Notched6,
    Notched10,
    Notched12,
    Notched20,
}

impl From<BossBarOverlay> for u8 {
    fn from(value: BossBarOverlay) -> Self {
        value as Self
    }
}
