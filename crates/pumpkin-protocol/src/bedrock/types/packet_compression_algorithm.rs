use pumpkin_macros::TryFromRepr;

use crate::serial::PacketWrite;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketWrite, TryFromRepr)]
#[repr(u16)]
pub enum PacketCompressionAlgorithm {
    ZLib,
    Snappy,
    None = 65535,
}

impl From<PacketCompressionAlgorithm> for u16 {
    fn from(value: PacketCompressionAlgorithm) -> Self {
        value as Self
    }
}
