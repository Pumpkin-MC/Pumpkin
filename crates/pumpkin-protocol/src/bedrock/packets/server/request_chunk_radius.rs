// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketRead;

/// Sent by the client to request a specific chunk render distance from the server.
#[derive(PacketRead, Debug)]
#[packet(69)]
pub struct SRequestChunkRadius {
    /// Requested chunk render radius in chunks.
    #[serial(varint)]
    pub chunk_radius: i32,
    /// Upper limit of chunk render radius requested by the client settings.
    pub max_chunk_radius: u8,
}
