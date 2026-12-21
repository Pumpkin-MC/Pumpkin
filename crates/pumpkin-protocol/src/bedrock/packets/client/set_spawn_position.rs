// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{
    bedrock::types::{DimensionType, SpawnPositionType},
    serial::PacketWrite,
};

/// Updates the player or world spawn coordinates, affecting respawning and compass orientation.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-spawn-position-packet/>
#[derive(Clone, Copy, PacketWrite)]
#[packet(43)]
pub struct CSetSpawnPosition {
    /// Determines whether this update configures a player-specific or world spawn location.
    pub spawn_position_type: SpawnPositionType,
    /// Spawn coordinates being set.
    pub block_position: BlockPos,
    /// Dimension identifier associated with this spawn position.
    pub dimension_type: DimensionType,
    /// World spawn coordinates.
    pub spawn_block_pos: BlockPos,
}
