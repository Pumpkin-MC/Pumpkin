// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Sent by the server to transfer a single chunk of compressed resource pack data to the client.
#[derive(PacketRead, PacketWrite)]
#[packet(83)]
pub struct BResourcePackChunkData {
    /// Identifier of the pack (e.g. `UUID` or `UUID_version`).
    pub pack_id: String,
    /// 0-indexed sequential chunk number.
    pub chunk_index: u32,
    /// Byte offset within the total resource pack archive from which this chunk begins.
    pub data_offset: u64,
    /// Raw byte payload of the chunk.
    #[serial(max_items = 4 * 1024 * 1024)]
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let packet = BResourcePackChunkData {
            pack_id: "test-uuid-123_1.0.0".to_string(),
            chunk_index: 2,
            data_offset: 2097152,
            data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };

        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();

        let decoded = BResourcePackChunkData::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(decoded.pack_id, packet.pack_id);
        assert_eq!(decoded.chunk_index, packet.chunk_index);
        assert_eq!(decoded.data_offset, packet.data_offset);
        assert_eq!(decoded.data, packet.data);
    }
}
