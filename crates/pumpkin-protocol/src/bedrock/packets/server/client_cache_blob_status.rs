// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketRead;

const MAX_BLOB_IDS: u32 = 4095;

/// Sent by the client to report cache hits and misses for chunk blobs requested by the server.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/client-cache-blob-status-packet/>
#[derive(PacketRead)]
#[packet(135)]
pub struct SClientCacheBlobStatus {
    /// Hashes of chunk blobs not found in the client cache, which the server must send.
    #[serial(max_items = MAX_BLOB_IDS)]
    pub missing_ids: Vec<u64>,
    /// Hashes of chunk blobs successfully retrieved from the client cache.
    #[serial(max_items = MAX_BLOB_IDS)]
    pub found_ids: Vec<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

    /// Both lists with the given counts, every id zero.
    fn payload(miss_count: u32, hit_count: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        for count in [miss_count, hit_count] {
            VarUInt(count).write(&mut buf).unwrap();
            buf.resize(buf.len() + count as usize * size_of::<u64>(), 0);
        }
        buf
    }

    #[test]
    fn id_lists_hold_at_most_4095_entries() {
        let full =
            SClientCacheBlobStatus::read(&mut payload(MAX_BLOB_IDS, MAX_BLOB_IDS).as_slice())
                .unwrap();
        assert_eq!(full.missing_ids.len(), MAX_BLOB_IDS as usize);
        assert_eq!(full.found_ids.len(), MAX_BLOB_IDS as usize);

        for (miss_count, hit_count) in [(MAX_BLOB_IDS + 1, 0), (0, MAX_BLOB_IDS + 1)] {
            let err = SClientCacheBlobStatus::read(&mut payload(miss_count, hit_count).as_slice())
                .err()
                .unwrap();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }
}
