use pumpkin_util::math::vector2::Vector2;

use crate::serial::PacketWrite;

#[derive(PacketWrite)]
pub struct ChunkPos {
    #[serial(varint)]
    pub x: i32,
    #[serial(varint)]
    pub z: i32,
}

impl From<Vector2<i32>> for ChunkPos {
    fn from(value: Vector2<i32>) -> Self {
        Self {
            x: value.x,
            z: value.y,
        }
    }
}
