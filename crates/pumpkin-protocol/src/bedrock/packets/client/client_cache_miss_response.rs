// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::MissingBlobData, serial::PacketWrite};

/// Sent by the server in response to [`SClientCacheBlobStatus`](crate::bedrock::packets::server::client_cache_blob_status::SClientCacheBlobStatus) with requested chunk blobs.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/client-cache-miss-response-packet/>
#[derive(PacketWrite)]
#[packet(136)]
pub struct CClientCacheMissResponse {
    /// Array of blob byte payloads corresponding to missed blob hashes.
    #[serial(max_items = 4095)]
    pub missing_blobs: Vec<MissingBlobData>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial::PacketWrite;
    use bytes::Bytes;

    #[test]
    fn blobs_are_written_as_id_then_length_prefixed_data() {
        let packet = CClientCacheMissResponse {
            missing_blobs: vec![
                MissingBlobData {
                    blob_id: 0x0102_0304_0506_0708,
                    blob_data: Bytes::from_static(&[0xAA, 0xBB]),
                },
                MissingBlobData {
                    blob_id: 1,
                    blob_data: Bytes::new(),
                },
            ],
        };

        let mut bytes = Vec::new();
        packet.write(&mut bytes).unwrap();

        assert_eq!(
            bytes,
            [
                2, // blob count
                8, 7, 6, 5, 4, 3, 2, 1, // id, little endian
                2, 0xAA, 0xBB, // data
                1, 0, 0, 0, 0, 0, 0, 0, // id
                0, // empty data
            ]
        );
    }
}
