use std::io::{Error, Write};

use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{VarInt, codec::var_long::VarLong, serial::PacketWrite};

#[derive(Clone)]
pub enum MetadataValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Float(f32),
    String(String),
    CompoundTag,
    ItemPos(BlockPos),
    Int64(i64),
    Vec3(Vector3<f32>),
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
            Self::CompoundTag => 5,
            Self::ItemPos(_) => 6,
            Self::Int64(_) => 7,
            Self::Vec3(_) => 8,
        }
    }

    pub fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        match self {
            Self::Byte(v) => v.write(writer),
            Self::Short(v) => v.write(writer),
            Self::Int(v) => VarInt(*v).write(writer),
            Self::Float(v) => v.write(writer),
            Self::String(v) => v.write(writer),
            Self::CompoundTag => Err(Error::other("CompoundTag not implemented")),
            Self::ItemPos(v) => v.write(writer),
            Self::Int64(v) => VarLong(*v).write(writer),
            Self::Vec3(v) => v.write(writer),
        }
    }
}
