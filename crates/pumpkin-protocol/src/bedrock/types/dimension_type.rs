// Last verified for v2259

use crate::serial::{PacketRead, PacketWrite};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PacketRead, PacketWrite)]
pub struct DimensionType(#[serial(varint)] pub i32);

impl From<i32> for DimensionType {
    fn from(value: i32) -> Self {
        Self(value)
    }
}
