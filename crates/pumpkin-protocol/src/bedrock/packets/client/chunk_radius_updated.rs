// Last verified for v2259

use pumpkin_macros::packet;

use crate::{codec::var_int::VarInt, serial::PacketWrite};

/// Sent by the server in response to [`SRequestChunkRadius`](crate::bedrock::packets::server::request_chunk_radius::SRequestChunkRadius) to confirm the approved chunk render distance.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/chunk-radius-updated-packet/>
#[derive(PacketWrite)]
#[packet(70)]
pub struct CChunkRadiusUpdated {
    /// Approved chunk radius (in chunks) that the server will send to the client.
    pub chunk_radius: VarInt,
}
