// Last verified for v2259

use crate::serial::PacketRead;
use pumpkin_macros::packet;

/// Sent by the client during login to inform the server whether client-side chunk blob caching is supported.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/client-cache-status-packet/>
#[derive(PacketRead)]
#[packet(129)]
pub struct SClientCacheStatus {
    /// True if the client supports caching sub-chunk blobs by hash.
    pub is_cache_supported: bool,
}
