use pumpkin_util::math::position::BlockPos;

use crate::{bedrock::types::PlayerActionType, serial::PacketRead};

/// A block action (e.g. start/stop breaking) executed within a player input tick.
#[derive(Debug, PacketRead)]
pub struct PlayerBlockAction {
    /// Action category performed on the block.
    pub action: PlayerActionType,
    /// Targeted block coordinates.
    pub block_pos: BlockPos,
    /// Face of the block targeted.
    #[serial(varint)]
    pub face: i32,
}
