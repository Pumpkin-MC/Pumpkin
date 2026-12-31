// Last verified for v2259

use crate::serial::{PacketRead, PacketReadSlice, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite, PacketReadSlice)]
pub struct ActorRuntimeID(#[serial(varint)] pub u64);

impl From<u64> for ActorRuntimeID {
    fn from(value: u64) -> Self {
        Self(value)
    }
}
