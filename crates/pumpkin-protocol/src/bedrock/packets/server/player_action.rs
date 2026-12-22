// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{
    bedrock::types::PlayerActionType,
    codec::{var_int::VarInt, var_ulong::VarULong},
    serial::PacketRead,
};

/// Sent by the client when performing player actions such as mining, sprinting, sneaking, or dimensions changes.
#[derive(Debug, PacketRead)]
#[packet(36)]
pub struct SPlayerAction {
    /// Runtime entity ID of the executing player.
    pub player_runtime_id: VarULong,
    /// Specific action type triggered.
    pub action: PlayerActionType,
    /// Coordinates of the target block involved in the action, or zero if none.
    pub block_position: BlockPos,
    /// Result block position (e.g. adjacent position where a block would be placed).
    pub result_pos: BlockPos,
    /// Face of the block targeted by the action.
    pub face: VarInt,
}
