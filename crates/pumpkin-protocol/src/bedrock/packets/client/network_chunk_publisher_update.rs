// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_util::math::position::BlockPos;

use crate::{bedrock::types::ChunkPos, codec::var_uint::VarUInt, serial::PacketWrite};

/// Sent by the server to update the center anchor position and radius around which chunks remain loaded on the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/network-chunk-publisher-update-packet/>
#[derive(PacketWrite)]
#[packet(121)]
pub struct CNetworkChunkPublisherUpdate {
    /// Center block position of the loaded area.
    pub new_position_for_view: BlockPos,
    // Is in blocks, not chunks!
    /// Radius around the view position (measured in blocks, typically chunk radius * 16).
    pub new_radius_for_view: VarUInt,
    // TODO
    /// List of chunk coordinates saved in the client's cache.
    #[serial(u32_prefix, max_items = 9216)]
    pub server_built_chunks_list: Vec<ChunkPos>,
}

impl CNetworkChunkPublisherUpdate {
    #[must_use]
    pub const fn new(new_position_for_view: BlockPos, new_radius: u32) -> Self {
        Self {
            new_position_for_view,
            new_radius_for_view: VarUInt(new_radius),
            server_built_chunks_list: Vec::new(),
        }
    }
}
