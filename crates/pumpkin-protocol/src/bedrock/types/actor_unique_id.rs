// Last verified for v2259

use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
pub struct ActorUniqueID(#[serial(varint)] pub i64);

impl From<i64> for ActorUniqueID {
    fn from(value: i64) -> Self {
        Self(value)
    }
}
