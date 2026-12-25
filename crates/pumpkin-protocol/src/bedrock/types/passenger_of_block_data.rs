use crate::serial::PacketWrite;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use uuid::Uuid;

/// Data for a block that an entity is riding.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
pub struct PassengerOfBlockData {
    /// World position of the block.
    pub block_position: BlockPos,
    /// Offset relative to the block position.
    pub offset: Vector3<f32>,
    /// Rotation in degrees from 0 to 360.
    pub rotation: f32,
    /// Rotation limit in degrees from 0 to 360.
    pub rotation_limit: f32,
    /// Visual riding emote/pose.
    pub emote_type: u8,
    /// Hashed serialized ID of the block the entity is riding.
    pub block_type: u64,
    /// UUID of the behavior pack used to start riding the block.
    pub pack_uuid: Uuid,
}
