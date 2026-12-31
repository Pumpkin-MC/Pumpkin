// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Information describing a resource pack to be streamed in chunks to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-data-info-packet/>
#[derive(PacketRead, PacketWrite)]
#[packet(82)]
pub struct BResourcePackDataInfo {
    /// Identifier of the pack (e.g. `UUID` or `UUID_version`).
    pub resource_name: String,
    /// Maximum size of chunks in bytes (typically 1 MB = 1,048,576).
    pub chunk_size: u32,
    /// Total number of chunks the resource pack is divided into.
    pub number_of_chunks: u32,
    /// Total size of the compressed pack archive in bytes.
    pub file_size: u64,
    /// SHA-256 hash of the pack archive (32 bytes).
    ///
    /// Limits are not documented but are implied based on this being
    /// this kind of hash.
    #[serial(min_items = 32, max_items = 32)]
    pub file_hash: Vec<u8>,
    /// Whether the pack was bought from the Minecraft Marketplace.
    pub is_premium_pack: bool,
    /// Type of the resource pack (e.g. 1 for Addon, 6 for Resources).
    pub pack_type: u8,
}

impl BResourcePackDataInfo {
    pub const TYPE_INVALID: u8 = 0;
    pub const TYPE_ADDON: u8 = 1;
    pub const TYPE_CACHED: u8 = 2;
    pub const TYPE_COPY_PROTECTED: u8 = 3;
    pub const TYPE_BEHAVIORS: u8 = 4;
    pub const TYPE_PERSONA_PIECE: u8 = 5;
    pub const TYPE_RESOURCES: u8 = 6;
    pub const TYPE_SKINS: u8 = 7;
    pub const TYPE_WORLD_TEMPLATE: u8 = 8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let packet = BResourcePackDataInfo {
            resource_name: "test-uuid-123_1.0.0".to_string(),
            chunk_size: 1048576,
            number_of_chunks: 5,
            file_size: 5000000,
            file_hash: vec![0xab; 32],
            is_premium_pack: false,
            pack_type: BResourcePackDataInfo::TYPE_RESOURCES,
        };

        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();

        let decoded = BResourcePackDataInfo::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(decoded.resource_name, packet.resource_name);
        assert_eq!(decoded.chunk_size, packet.chunk_size);
        assert_eq!(decoded.number_of_chunks, packet.number_of_chunks);
        assert_eq!(decoded.file_size, packet.file_size);
        assert_eq!(decoded.file_hash, packet.file_hash);
        assert_eq!(decoded.is_premium_pack, packet.is_premium_pack);
        assert_eq!(decoded.pack_type, packet.pack_type);
    }
}
