use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::serial::PacketWrite;

#[derive(Clone, PacketWrite)]
#[repr(u8)]
pub enum MetadataValue {
    Byte(i8) = 0,
    Short(i16) = 1,
    Int(#[serial(varint)] i32) = 2,
    Float(f32) = 3,
    String(String) = 4,
    CompoundTag(NbtCompound) = 5,
    ItemPos(BlockPos) = 6,
    Int64(#[serial(varint)] i64) = 7,
    Vec3(Vector3<f32>) = 8,
}

impl MetadataValue {
    #[must_use]
    pub const fn type_id(&self) -> u32 {
        match self {
            Self::Byte(_) => 0,
            Self::Short(_) => 1,
            Self::Int(_) => 2,
            Self::Float(_) => 3,
            Self::String(_) => 4,
            Self::CompoundTag(_) => 5,
            Self::ItemPos(_) => 6,
            Self::Int64(_) => 7,
            Self::Vec3(_) => 8,
        }
    }
}

#[derive(Clone, PacketWrite)]
pub struct DataItemEntry {
    #[serial(varint)]
    pub id: u32,
    #[serial(varint)]
    payload_type: u32,
    pub payload: MetadataValue,
}

impl DataItemEntry {
    #[must_use]
    pub const fn new(id: u32, payload: MetadataValue) -> Self {
        Self {
            id,
            payload_type: payload.type_id(),
            payload,
        }
    }
}
