use bytes::Bytes;

use crate::serial::PacketWrite;

/// Payload data for a requested chunk blob that was missing from the client cache.
#[derive(PacketWrite, Clone, Debug)]
pub struct MissingBlobData {
    /// 64-bit hash identifier of the blob.
    pub blob_id: u64,
    /// Raw serialized byte payload of the chunk blob.
    #[serial(max_length = u32::MAX)]
    pub blob_data: Bytes,
}
