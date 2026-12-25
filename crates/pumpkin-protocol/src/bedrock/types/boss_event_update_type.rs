use pumpkin_macros::TryFromRepr;

use crate::serial::{PacketRead, PacketWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite, PacketRead, TryFromRepr)]
#[repr(u8)]
pub enum BossEventUpdateType {
    Show,
    RegisterPlayer,
    Hide,
    UnregisterPlayer,
    HealthPercentage,
    Title,
    AppearanceProperties,
    Texture,
    Request,
}

impl From<BossEventUpdateType> for u8 {
    fn from(value: BossEventUpdateType) -> Self {
        value as Self
    }
}
