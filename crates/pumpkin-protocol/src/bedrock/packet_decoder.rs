use std::io::{Cursor, Read};

#[cfg(feature = "monitoring")]
use crate::monitoring::{CodecObserver, Stage, Timer};

use crate::{
    CompressionThreshold, MAX_PACKET_DATA_SIZE, PacketDecodeError, RawPacket,
    bedrock::{BEDROCK_GAME_PACKET, SubClient},
    codec::var_uint::VarUInt,
    ser::ReadingError,
};

/// A decoded Bedrock game packet together with its 2-bit sender and target sub-client routing IDs.
pub struct BedrockGamePacket {
    /// Decoded game packet ID and payload bytes.
    pub packet: RawPacket,
    /// Sub-client slot that originated this packet (`0` = primary client, `1..=3` = split-screen).
    pub sender_sub_client: SubClient,
    /// Sub-client slot this packet is addressed to (`0` = primary client/server, `1..=3` = split-screen).
    pub target_sub_client: SubClient,
}

/// Decodes incoming Bedrock game packets and decompresses batched network frames.
pub struct BedrockBatchDecoder {
    compression: Option<CompressionThreshold>,
    prefixed_compression: bool,
    #[cfg(feature = "monitoring")]
    observer: Option<std::sync::Arc<dyn CodecObserver>>,
}

impl Default for BedrockBatchDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl BedrockBatchDecoder {
    /// Creates a new uncompressed batch decoder.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            compression: None,
            prefixed_compression: true,
            #[cfg(feature = "monitoring")]
            observer: None,
        }
    }

    /// Installs an observer for this connection.
    #[cfg(feature = "monitoring")]
    pub fn set_observer(&mut self, observer: std::sync::Arc<dyn CodecObserver>) {
        self.observer = Some(observer);
    }

    /// Sets the decompression threshold for incoming batch frames.
    pub const fn set_compression(&mut self, threshold: CompressionThreshold) {
        self.compression = Some(threshold);
    }

    /// Sets whether compressed batch frames include the 1-byte compression method prefix (`1.20.60+`).
    pub const fn set_prefixed_compression(&mut self, prefixed: bool) {
        self.prefixed_compression = prefixed;
    }

    /// Validates the frame header, handles decompression if active, and extracts the raw batch payload.
    #[expect(
        clippy::unused_async,
        reason = "Preserves async API compatibility for select loops"
    )]
    pub async fn get_packet_payload(
        &mut self,
        full_packet: Vec<u8>,
    ) -> Result<Vec<u8>, PacketDecodeError> {
        if full_packet.is_empty() {
            return Err(PacketDecodeError::MalformedLength("Empty packet".into()));
        }

        // NetherNet carries the batch without the Bedrock game-packet marker.
        // The transport adapter restores it before decoding.
        if full_packet[0] != BEDROCK_GAME_PACKET {
            return Err(PacketDecodeError::MalformedLength(format!(
                "Missing 0xfe header (found 0x{:02x})",
                full_packet[0]
            )));
        }

        let full_packet_payload = &full_packet[1..];

        // If compression is NOT enabled yet, the payload starts at index 0 of full_packet_payload
        if self.compression.is_none() {
            let payload = full_packet_payload;
            if payload.len() > MAX_PACKET_DATA_SIZE {
                return Err(PacketDecodeError::TooLong);
            }
            return Ok(payload.to_vec());
        }

        if !self.prefixed_compression {
            #[cfg(feature = "monitoring")]
            let _timer = Timer::start(self.observer.as_deref(), Stage::Decompression);
            let mut decoder = flate2::read::DeflateDecoder::new(full_packet_payload)
                .take(MAX_PACKET_DATA_SIZE as u64 + 1);
            let mut decompressed = Vec::new();
            decoder
                .read_to_end(&mut decompressed)
                .map_err(|e| PacketDecodeError::FailedDecompression(e.to_string()))?;
            if decompressed.len() > MAX_PACKET_DATA_SIZE {
                return Err(PacketDecodeError::TooLong);
            }
            return Ok(decompressed);
        }

        // If prefixed compression IS enabled, Bedrock expects a compression method byte at index 0 of full_packet_payload.
        let compression_method = full_packet_payload.first().ok_or_else(|| {
            PacketDecodeError::MalformedLength("Missing Bedrock compression method".into())
        })?;
        let data_start = 1;

        match compression_method {
            0x00 => {
                #[cfg(feature = "monitoring")]
                let _timer = Timer::start(self.observer.as_deref(), Stage::Decompression);
                let compressed_payload = &full_packet_payload[data_start..];
                let mut decoder = flate2::read::DeflateDecoder::new(compressed_payload)
                    .take(MAX_PACKET_DATA_SIZE as u64 + 1);
                let mut decompressed = Vec::new();
                decoder
                    .read_to_end(&mut decompressed)
                    .map_err(|e| PacketDecodeError::FailedDecompression(e.to_string()))?;
                if decompressed.len() > MAX_PACKET_DATA_SIZE {
                    return Err(PacketDecodeError::TooLong);
                }
                Ok(decompressed)
            }
            0xff => {
                // None (Compression enabled but this specific packet is raw)
                let payload = &full_packet_payload[data_start..];
                if payload.len() > MAX_PACKET_DATA_SIZE {
                    return Err(PacketDecodeError::TooLong);
                }
                Ok(payload.to_vec())
            }
            _ => Err(PacketDecodeError::FailedDecompression(format!(
                "Unsupported compression method: 0x{compression_method:02x}"
            ))),
        }
    }

    /// Reads the next game packet header (including sub-client IDs) and payload from a decompressed batch frame reader.
    pub fn get_game_packet_with_subclient(
        &mut self,
        decompressed_reader: &mut Cursor<Vec<u8>>,
    ) -> Result<BedrockGamePacket, PacketDecodeError> {
        #[cfg(feature = "monitoring")]
        let _timer = Timer::start(self.observer.as_deref(), Stage::Decoding);
        let packet_len = VarUInt::decode(decompressed_reader).map_err(|err| match err {
            ReadingError::CleanEOF(_) => PacketDecodeError::ConnectionClosed,
            err => PacketDecodeError::MalformedLength(err.to_string()),
        })?;
        let packet_len = packet_len.0 as usize;
        if packet_len == 0 {
            return Err(PacketDecodeError::MalformedLength(
                "Bedrock game packet length is zero".into(),
            ));
        }
        if packet_len > MAX_PACKET_DATA_SIZE {
            return Err(PacketDecodeError::TooLong);
        }

        let var_header = VarUInt::decode(decompressed_reader)?;
        let header = var_header.0 & 0x3FFF;
        let gamepacket_id = (header & 0x3FF) as u16;
        let sender_sub_client =
            SubClient::from_u8(((header >> 10) & 0x03) as u8).unwrap_or(SubClient::Main);
        let target_sub_client =
            SubClient::from_u8(((header >> 12) & 0x03) as u8).unwrap_or(SubClient::Main);

        let header_size = var_header.written_size();
        if packet_len < header_size {
            return Err(PacketDecodeError::MalformedLength(format!(
                "Bedrock game packet length {packet_len} is smaller than header size {header_size}"
            )));
        }

        let payload_len = packet_len - header_size;
        let remaining = decompressed_reader
            .get_ref()
            .len()
            .saturating_sub(decompressed_reader.position() as usize);
        if payload_len > remaining {
            return Err(PacketDecodeError::MalformedLength(format!(
                "Bedrock game packet payload length {payload_len} exceeds remaining batch bytes {remaining}"
            )));
        }

        let mut payload = vec![0; payload_len].into_boxed_slice();
        decompressed_reader
            .read_exact(&mut payload)
            .map_err(|err| PacketDecodeError::FailedDecompression(err.to_string()))?;

        Ok(BedrockGamePacket {
            packet: RawPacket {
                id: i32::from(gamepacket_id),
                payload: payload.into(),
            },
            sender_sub_client,
            target_sub_client,
        })
    }

    /// Reads the next game packet header and payload from a decompressed batch frame reader.
    pub fn get_game_packet(
        &mut self,
        decompressed_reader: &mut Cursor<Vec<u8>>,
    ) -> Result<RawPacket, PacketDecodeError> {
        self.get_game_packet_with_subclient(decompressed_reader)
            .map(|decoded| decoded.packet)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::bedrock::{SubClient, packet_encoder::BedrockBatchEncoder};

    use super::*;

    #[test]
    fn roundtrips_sub_client_header_ids() {
        let encoder = BedrockBatchEncoder::new();
        let mut decoder = BedrockBatchDecoder::new();
        let all = [
            SubClient::Main,
            SubClient::SubClient0,
            SubClient::SubClient1,
            SubClient::SubClient2,
        ];

        for sender in all {
            for target in all {
                let mut wire_buf = Vec::new();
                encoder
                    .write_game_packet(94, sender, target, b"hello", &mut wire_buf)
                    .expect("encode Bedrock game packet");

                let mut cursor = Cursor::new(wire_buf[1..].to_vec());
                let decoded = decoder
                    .get_game_packet_with_subclient(&mut cursor)
                    .expect("decode Bedrock game packet");

                assert_eq!(decoded.packet.id, 94);
                assert_eq!(decoded.sender_sub_client, sender);
                assert_eq!(decoded.target_sub_client, target);
                assert_eq!(decoded.packet.payload.as_ref(), b"hello");
            }
        }
    }

    #[test]
    fn decodes_payload_larger_than_two_mib() {
        const PAYLOAD_LEN: usize = 2 * 1024 * 1024 + 1;
        let payload = vec![0x2a; PAYLOAD_LEN];
        let mut wire_buf = Vec::new();
        let network_encoder = BedrockBatchEncoder::new();
        network_encoder
            .write_game_packet(
                0x01,
                SubClient::Main,
                SubClient::Main,
                &payload,
                &mut wire_buf,
            )
            .expect("encode Bedrock game packet");

        let mut cursor = Cursor::new(wire_buf[1..].to_vec());
        let mut decoder = BedrockBatchDecoder::new();

        let packet = decoder
            .get_game_packet(&mut cursor)
            .expect("decode Bedrock game packet");

        assert_eq!(packet.id, 0x01);
        assert_eq!(packet.payload.len(), PAYLOAD_LEN);
        assert_eq!(packet.payload.as_ref(), payload.as_slice());
    }
}
