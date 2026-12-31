// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Sent by the client to request a specific chunk of a resource pack being downloaded.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-chunk-request-packet/>
#[derive(Clone, Debug, PartialEq, Eq, PacketRead, PacketWrite)]
#[packet(84)]
pub struct BResourcePackChunkRequest {
    /// Identifier of the resource pack being requested (`UUID` or `UUID_version`).
    pub resource_name: String,
    /// Sequential index of the requested chunk (starts at 0).
    ///
    /// Docs show i32 with minimum 0. We use u32 with max of i32::MAX
    /// to match `BResourcePackChunkData` instead (while preserving limits).
    #[serial(maximum = i32::MAX as u32)]
    pub chunk: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let packet = BResourcePackChunkRequest {
            resource_name: "test-uuid-123_1.0.0".to_string(),
            chunk: 3,
        };

        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();

        let decoded = BResourcePackChunkRequest::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(decoded, packet);
    }
}
