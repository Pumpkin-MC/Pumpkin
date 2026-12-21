use crate::{VarInt, bedrock::types::ItemStackResponseContainerInfo, serial::PacketWrite};

/// Status result and slot updates for an individual item stack request.
#[derive(Debug, Clone, PacketWrite)]
pub struct ItemStackResponseInfo {
    // TODO: proper enum
    /// Status code of the response (`0` = Success, `1` = Error).
    pub result: u8, // 0 = SUCCESS, 1 = ERROR
    /// Request ID matching the client's `ItemStackRequest`.
    pub client_request_id: VarInt,
    /// Container slot updates applied as a consequence of the request.
    pub containers: Option<Vec<ItemStackResponseContainerInfo>>,
}
