// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Sent by the server to transfer a single chunk of compressed resource pack data to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-chunk-data-packet/>
#[derive(PacketRead, PacketWrite)]
#[packet(83)]
pub struct BResourcePackChunkData {
    /// Identifier of the pack (e.g. `UUID` or `UUID_version`).
    pub resource_name: String,
    /// 0-indexed sequential chunk number.
    pub chunk_id: u32,
    /// Byte offset within the total resource pack archive from which this chunk begins.
    pub byte_offset: u64,
    /// Raw byte payload of the chunk.
    ///
    /// The following limit is not documented. However the
    /// implicit default is 64KiB, so we raise it to something more
    /// reasonable.
    #[serial(max_items = 4 * 1024 * 1024)]
    pub chunk_data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let packet = BResourcePackChunkData {
            resource_name: "test-uuid-123_1.0.0".to_string(),
            chunk_id: 2,
            byte_offset: 2097152,
            chunk_data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };

        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();

        let decoded = BResourcePackChunkData::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(decoded.resource_name, packet.resource_name);
        assert_eq!(decoded.chunk_id, packet.chunk_id);
        assert_eq!(decoded.byte_offset, packet.byte_offset);
        assert_eq!(decoded.chunk_data, packet.chunk_data);
    }
}
