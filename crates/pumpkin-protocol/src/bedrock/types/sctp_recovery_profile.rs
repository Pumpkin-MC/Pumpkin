use pumpkin_macros::TryFromRepr;

use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite, TryFromRepr)]
#[repr(u8)]
pub enum SctpRecoveryProfile {
    Default,
    Fast,
    Balanced,
}

impl From<SctpRecoveryProfile> for u8 {
    fn from(value: SctpRecoveryProfile) -> Self {
        value as Self
    }
}
