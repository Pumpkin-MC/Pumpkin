use pumpkin_util::math::vector2::Vector2;

use crate::{codec::var_int::VarInt, serial::PacketWrite};

#[derive(PacketWrite)]
pub struct ChunkPos {
    pub x: VarInt,
    pub z: VarInt,
}

impl From<Vector2<i32>> for ChunkPos {
    fn from(value: Vector2<i32>) -> Self {
        ChunkPos {
            x: value.x.into(),
            z: value.y.into(),
        }
    }
}
