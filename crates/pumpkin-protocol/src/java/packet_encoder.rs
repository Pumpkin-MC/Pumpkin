use aes::cipher::KeyIvInit;
use bytes::Bytes;
use flate2::{Compress, Compression, FlushCompress, Status};
use pumpkin_util::version::JavaMinecraftVersion;
use std::cell::Cell;
use thiserror::Error;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::{
    Aes128Cfb8Enc, ClientPacket, CompressionLevel, CompressionThreshold, MAX_PACKET_DATA_SIZE,
    MAX_PACKET_SIZE, PacketEncodeError, VarInt, WritingError, ser::NetworkWriteExt,
};

struct Deflater {
    level: CompressionLevel,
    compressor: Compress,
    output: Vec<u8>,
}

thread_local! {
    // Compression finishes before I/O, so connections on this thread can reuse one compressor.
    static DEFLATER: Cell<Option<Deflater>> = const { Cell::new(None) };
}

fn with_compressed(
    data: &[u8],
    level: CompressionLevel,
    append: impl FnOnce(&[u8]) -> Result<(), PacketEncodeError>,
) -> Result<(), PacketEncodeError> {
    // A nested encoder needs its own compression stream.
    let mut state = DEFLATER
        .take()
        .filter(|state| state.level == level)
        .unwrap_or_else(|| Deflater {
            level,
            compressor: Compress::new(Compression::new(level), true),
            output: Vec::new(),
        });
    state.compressor.reset();
    state.output.clear();
    state.output.reserve(data.len() + data.len() / 16 + 64);
    let status = state
        .compressor
        .compress_vec(data, &mut state.output, FlushCompress::Finish)
        .map_err(|err| PacketEncodeError::CompressionFailed(err.to_string()))?;
    if !matches!(status, Status::StreamEnd) {
        return Err(PacketEncodeError::CompressionFailed(format!(
            "Unexpected compressor status: {status:?}"
        )));
    }
    let result = append(&state.output);
    if state.output.capacity() > MAX_PACKET_SIZE as usize {
        state.output = Vec::new();
    }
    DEFLATER.set(Some(state));
    result
}

fn append_frame(
    payload: &[u8],
    raw: Option<VarInt>,
    out: &mut Vec<u8>,
) -> Result<(), PacketEncodeError> {
    let len = payload.len() + raw.as_ref().map_or(0, VarInt::written_size);
    let length = VarInt::try_from(len).map_err(|_| PacketEncodeError::TooLong(len))?;
    let total = length.written_size() + len;
    if total > MAX_PACKET_SIZE as usize {
        return Err(PacketEncodeError::TooLong(total));
    }

    out.reserve(total);
    for field in std::iter::once(length).chain(raw) {
        field
            .encode(out)
            .map_err(|err| PacketEncodeError::Message(err.to_string()))?;
    }
    out.extend_from_slice(payload);
    Ok(())
}

/// Frames Java packets using the connection's compression settings and cipher.
pub struct TCPNetworkEncoder<W: AsyncWrite + Unpin> {
    writer: W,
    cipher: Option<Aes128Cfb8Enc>,
    compression: Option<(CompressionThreshold, CompressionLevel)>,
}

impl<W: AsyncWrite + Unpin> TCPNetworkEncoder<W> {
    pub const fn new(writer: W) -> Self {
        Self {
            writer,
            cipher: None,
            compression: None,
        }
    }

    pub const fn set_compression(
        &mut self,
        compression_info: (CompressionThreshold, CompressionLevel),
    ) {
        self.compression = Some(compression_info);
    }

    /// NOTE: Encryption can only be set; a minecraft stream cannot go back to being unencrypted
    pub fn set_encryption(
        &mut self,
        key: &[u8; 16],
        iv: &[u8; 16],
    ) -> Result<(), PacketEncodeError> {
        if self.cipher.is_some() {
            return Err(PacketEncodeError::Message(
                "Encryption already enabled".into(),
            ));
        }
        let cipher = Aes128Cfb8Enc::new_from_slices(key, iv)
            .map_err(|_| PacketEncodeError::Message("Invalid key".into()))?;
        self.cipher = Some(cipher);
        Ok(())
    }

    /// Frames and writes one packet. Call [`Self::flush`] to flush buffered data.
    ///
    /// The first `VarInt` counts the bytes after it. With compression enabled, a second
    /// `VarInt` gives the uncompressed length of the packet ID and data. Below the
    /// threshold this field is zero and the payload stays uncompressed.
    pub async fn write_packet(&mut self, packet_data: Bytes) -> Result<(), PacketEncodeError> {
        let mut frame = Vec::new();
        self.frame_packet(&packet_data, &mut frame)?;
        self.write_frame(&mut frame).await
    }

    /// Encrypts the owned frame in place, then writes the resulting ciphertext through
    /// the existing writer. On a write error, the connection must be discarded:
    /// the cipher has already advanced and the frame cannot be retried.
    pub async fn write_frame(&mut self, frame: &mut [u8]) -> Result<(), PacketEncodeError> {
        if let Some(cipher) = &mut self.cipher {
            cipher.encrypt(frame);
        }
        self.writer
            .write_all(frame)
            .await
            .map_err(|err| PacketEncodeError::Message(err.to_string()))
    }

    /// Writes shared frames without modifying the original bytes.
    /// As with [`Self::write_frame`], discard the connection after a write error.
    pub async fn write_shared_frames(&mut self, data: &[u8]) -> Result<(), PacketEncodeError> {
        if self.cipher.is_some() {
            const BLOCK: usize = 32 * 1024;
            let mut buffer = Vec::with_capacity(data.len().min(BLOCK));
            for block in data.chunks(BLOCK) {
                buffer.clear();
                buffer.extend_from_slice(block);
                self.write_frame(&mut buffer).await?;
            }
            return Ok(());
        }
        self.writer
            .write_all(data)
            .await
            .map_err(|err| PacketEncodeError::Message(err.to_string()))
    }

    #[must_use]
    pub const fn compression_settings(&self) -> Option<(CompressionThreshold, CompressionLevel)> {
        self.compression
    }

    #[must_use]
    pub fn is_compressing_packet(&self, packet_data: &[u8]) -> bool {
        self.compression_level_for(packet_data).is_some()
    }

    /// Returns the minimum packet size in bytes for compression, or `None` if disabled.
    #[must_use]
    pub const fn compression_threshold(&self) -> Option<CompressionThreshold> {
        match self.compression {
            Some((threshold, _)) => Some(threshold),
            None => None,
        }
    }

    /// Returns the negotiated compression level if this packet needs compression.
    #[must_use]
    pub fn compression_level_for(&self, packet_data: &[u8]) -> Option<CompressionLevel> {
        let (threshold, level) = self.compression?;
        (packet_data.len() >= threshold).then_some(level)
    }

    pub fn frame_packet(
        &mut self,
        packet_data: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), PacketEncodeError> {
        let data_len = packet_data.len();
        // Below the compression threshold, the zero data length takes one extra byte.
        match self.compression {
            None if data_len < 128 => {
                out.push(data_len as u8);
                out.extend_from_slice(packet_data);
                return Ok(());
            }
            Some((minimum, _)) if data_len < 127 && data_len < minimum => {
                out.extend_from_slice(&[data_len as u8 + 1, 0]);
                out.extend_from_slice(packet_data);
                return Ok(());
            }
            _ => {}
        }
        if data_len > MAX_PACKET_DATA_SIZE {
            return Err(PacketEncodeError::TooLong(data_len));
        }

        if let Some(level) = self.compression_level_for(packet_data) {
            let raw =
                VarInt::try_from(data_len).map_err(|_| PacketEncodeError::TooLong(data_len))?;
            return with_compressed(packet_data, level, |payload| {
                append_frame(payload, Some(raw), out)
            });
        }
        append_frame(packet_data, self.compression.map(|_| VarInt(0)), out)
    }

    pub async fn flush(&mut self) -> Result<(), PacketEncodeError> {
        self.writer
            .flush()
            .await
            .map_err(|err| PacketEncodeError::Message(err.to_string()))
    }
}

pub fn write_packet<P: ClientPacket + ?Sized>(
    packet: &P,
    version: &JavaMinecraftVersion,
    mut write: impl std::io::Write,
) -> Result<(), WritingError> {
    let version_number = P::to_id(*version);
    if version_number == -1 {
        return Err(WritingError::UnsupportedVersion(*version));
    }
    write.write_var_int(&VarInt(version_number))?;
    packet.write_packet_data(write, version)
}

pub fn serialize_packet<P: ClientPacket + ?Sized>(
    packet: &P,
    version: &JavaMinecraftVersion,
) -> Result<Bytes, WritingError> {
    let mut packet_buf = Vec::new();
    write_packet(packet, version, &mut packet_buf)?;
    Ok(packet_buf.into())
}

#[derive(Error, Debug)]
#[error("Invalid compression Level")]
pub struct CompressionLevelError;

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::java::client::status::CStatusResponse;
    use crate::packet::MultiVersionJavaPacket;
    use crate::ser::{NetworkReadExt, NetworkWriteExt};
    use crate::{ClientPacket, ReadingError};
    use aes::Aes128;
    use cfb8::Decryptor as Cfb8Decryptor;
    use flate2::read::ZlibDecoder;
    use pumpkin_data::packet::clientbound::status::STATUS_RESPONSE;
    use pumpkin_macros::java_packet;
    use pumpkin_util::version::JavaMinecraftVersion;

    /// Define a custom packet for testing maximum packet size
    #[java_packet(STATUS_RESPONSE)]
    pub struct MaxSizePacket {
        data: Vec<u8>,
    }

    impl MaxSizePacket {
        pub fn new(size: usize) -> Self {
            Self {
                data: vec![0xAB; size], // Fill with arbitrary data
            }
        }
    }

    impl ClientPacket for MaxSizePacket {
        fn write_packet_data(
            &self,
            mut write: impl std::io::Write,
            _version: &JavaMinecraftVersion,
        ) -> Result<(), crate::WritingError> {
            write
                .write_all(&self.data)
                .map_err(crate::WritingError::IoError)?;
            Ok(())
        }
    }

    /// Helper function to decode a `VarInt` from bytes
    fn decode_varint(buffer: &mut &[u8]) -> Result<i32, ReadingError> {
        Ok(buffer.get_var_int()?.0)
    }

    /// Helper function to decompress data using libdeflater's Zlib decompressor
    fn decompress_zlib(data: &[u8], expected_size: usize) -> Result<Vec<u8>, std::io::Error> {
        assert!(!data.is_empty());
        let mut decompressed = vec![0u8; expected_size];
        ZlibDecoder::new(data).read_exact(&mut decompressed)?;
        Ok(decompressed)
    }

    /// Helper function to decrypt data using AES-128 CFB-8 mode
    fn decrypt_aes128(
        encrypted_data: &mut [u8],
        key: &[u8; 16],
        iv: &[u8; 16],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut decryptor =
            Cfb8Decryptor::<Aes128>::new_from_slices(key, iv).map_err(|_| "Invalid key/iv")?;
        decryptor.decrypt(encrypted_data);
        Ok(())
    }

    /// Helper function to build a packet with optional compression and encryption
    async fn build_packet_with_encoder<T: ClientPacket>(
        packet: &T,
        compression_info: Option<(CompressionThreshold, CompressionLevel)>,
        key: Option<&[u8; 16]>,
    ) -> Result<Box<[u8]>, Box<dyn std::error::Error>> {
        let mut buf = Vec::new();
        let mut encoder = TCPNetworkEncoder::new(&mut buf);
        if let Some(compression_info) = compression_info {
            encoder.set_compression(compression_info);
        }

        if let Some(key) = key {
            encoder
                .set_encryption(key, key)
                .map_err(|e| e.to_string())?;
        }

        let mut packet_buf = Vec::new();
        let writer = &mut packet_buf;
        writer.write_var_int(&VarInt(T::to_id(JavaMinecraftVersion::V_1_21_11)))?;
        packet.write_packet_data(writer, &JavaMinecraftVersion::V_1_21_11)?;

        encoder
            .write_packet(packet_buf.into())
            .await
            .map_err(|e| e.to_string())?;

        Ok(buf.into_boxed_slice())
    }

    /// Test encoding without compression and encryption
    #[tokio::test]
    async fn encode_without_compression_and_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet
        let packet =
            CStatusResponse::new(String::from("{\"description\": \"A Minecraft Server\"}"));

        // Build the packet without compression and encryption
        let packet_bytes = build_packet_with_encoder(&packet, None, None).await?;

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read packet ID VarInt
        let decoded_packet_id = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        // We need to obtain the expected payload
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;

        assert_eq!(buffer, expected_payload);
        Ok(())
    }

    /// Test encoding with compression
    #[tokio::test]
    async fn encode_with_compression() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet
        let packet = CStatusResponse::new("{\"description\": \"A Minecraft Server\"}".to_string());

        // Build the packet with compression enabled
        let packet_bytes = build_packet_with_encoder(&packet, Some((0, 6)), None).await?;

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read data length VarInt (uncompressed data length)
        let data_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;
        let uncompressed_data_length =
            VarInt(CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)).written_size()
                + expected_payload.len();
        assert_eq!(data_length as usize, uncompressed_data_length);

        // Remaining buffer is the compressed data
        let compressed_data = buffer;

        // Decompress the data
        let decompressed_data = decompress_zlib(compressed_data, data_length as usize)?;

        // Verify packet ID and payload
        let mut decompressed_buffer = &decompressed_data[..];

        // Read packet ID VarInt
        let decoded_packet_id =
            decode_varint(&mut decompressed_buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        assert_eq!(decompressed_buffer, expected_payload);
        Ok(())
    }

    /// Test encoding with encryption
    #[tokio::test]
    async fn encode_with_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet
        let packet = CStatusResponse::new("{\"description\": \"A Minecraft Server\"}".to_string());

        // Encryption key and IV (IV is the same as key in this case)
        let key = [0x00u8; 16]; // Example key

        // Build the packet with encryption enabled (no compression)
        let mut packet_bytes = build_packet_with_encoder(&packet, None, Some(&key)).await?;

        // Decrypt the packet
        decrypt_aes128(&mut packet_bytes, &key, &key)?;

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read packet ID VarInt
        let decoded_packet_id = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;
        assert_eq!(buffer, expected_payload);
        Ok(())
    }

    /// Test encoding with both compression and encryption
    #[tokio::test]
    async fn encode_with_compression_and_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet
        let packet = CStatusResponse::new("{\"description\": \"A Minecraft Server\"}".to_string());

        // Encryption key and IV (IV is the same as key in this case)
        let key = [0x01u8; 16]; // Example key

        // Build the packet with both compression and encryption enabled
        // Compression threshold is set to 0 to force compression
        let mut packet_bytes = build_packet_with_encoder(&packet, Some((0, 6)), Some(&key)).await?;

        // Decrypt the packet
        decrypt_aes128(&mut packet_bytes, &key, &key)?;

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read data length VarInt (uncompressed data length)
        let data_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;
        let uncompressed_data_length =
            VarInt(CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)).written_size()
                + expected_payload.len();
        assert_eq!(data_length as usize, uncompressed_data_length);

        // Remaining buffer is the compressed data
        let compressed_data = buffer;

        // Decompress the data
        let decompressed_data = decompress_zlib(compressed_data, data_length as usize)?;

        // Verify packet ID and payload
        let mut decompressed_buffer = &decompressed_data[..];

        // Read packet ID VarInt
        let decoded_packet_id =
            decode_varint(&mut decompressed_buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        assert_eq!(decompressed_buffer, expected_payload);
        Ok(())
    }

    /// Test encoding with zero-length payload
    #[tokio::test]
    async fn encode_with_zero_length_payload() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet with empty payload
        let packet = CStatusResponse::new(String::new());

        // Build the packet without compression and encryption
        let packet_bytes = build_packet_with_encoder(&packet, None, None).await?;

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read packet ID VarInt
        let decoded_packet_id = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload (empty)
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;

        assert_eq!(
            buffer.len(),
            expected_payload.len(),
            "Payload length mismatch"
        );
        assert_eq!(buffer, expected_payload);
        Ok(())
    }

    /// Test encoding with maximum length payload
    #[tokio::test]
    async fn encode_with_maximum_string_length() -> Result<(), Box<dyn std::error::Error>> {
        // Maximum allowed string length is 32767 bytes
        let max_string_length = 32767;
        let payload_str = "A".repeat(max_string_length);
        let packet = CStatusResponse::new(payload_str);

        // Build the packet without compression and encryption
        let packet_bytes = build_packet_with_encoder(&packet, None, None).await?;

        // Verify that the packet size does not exceed MAX_PACKET_SIZE as usize
        assert!(
            packet_bytes.len() <= MAX_PACKET_SIZE as usize,
            "Packet size exceeds maximum allowed size"
        );

        // Decode the packet manually to verify correctness
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read packet ID VarInt
        let decoded_packet_id = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        // Assume packet ID is 0 for CStatusResponse
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;

        assert_eq!(buffer, expected_payload);
        Ok(())
    }

    /// Test encoding a packet that exceeds `MAX_PACKET_SIZE` as usize
    #[tokio::test]
    async fn encode_packet_exceeding_maximum_size() -> Result<(), Box<dyn std::error::Error>> {
        // Create a custom packet with data exceeding MAX_PACKET_SIZE as usize
        let data_size = MAX_PACKET_SIZE as usize + 1; // Exceed by 1 byte
        let packet = MaxSizePacket::new(data_size);

        // Build the packet without compression and encryption
        // This should return PacketEncodeError::TooLong
        let result = build_packet_with_encoder(&packet, None, None).await;
        assert!(result.is_err());
        // We can't easily check for TooLong since it's boxed, but we verified it returns an error
        Ok(())
    }

    #[test]
    fn interleaved_connections_reset_compression_and_use_their_own_level()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        let mut legacy = TCPNetworkEncoder::new(tokio::io::sink());
        let mut current = TCPNetworkEncoder::new(tokio::io::sink());
        legacy.set_compression((0, 0));
        current.set_compression((0, 9));
        let older = serialize_packet(
            &CStatusResponse::new("legacy".repeat(512)),
            &JavaMinecraftVersion::V_1_21_11,
        )?;
        let newer = serialize_packet(
            &CStatusResponse::new("current".repeat(512)),
            &CURRENT_MC_VERSION,
        )?;
        let mut wire = Vec::new();
        legacy.frame_packet(&older, &mut wire)?;
        current.frame_packet(&newer, &mut wire)?;
        current.frame_packet(&older, &mut wire)?;
        legacy.frame_packet(&newer, &mut wire)?;
        let mut frames = wire.as_slice();
        for (data, shrinks) in [
            (&older, false),
            (&newer, true),
            (&older, true),
            (&newer, false),
        ] {
            let length = decode_varint(&mut frames).map_err(|e| e.to_string())? as usize;
            let (mut frame, rest) = frames.split_at(length);
            frames = rest;
            let raw = decode_varint(&mut frame).map_err(|e| e.to_string())? as usize;
            assert_eq!(raw, data.len());
            assert_eq!(frame.len() < raw, shrinks);
            assert_eq!(decompress_zlib(frame, raw)?, data.as_ref());
        }
        assert!(frames.is_empty());
        Ok(())
    }

    #[test]
    fn a_nested_encoder_can_run_while_another_write_is_cancelled()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::task::{Context, Waker};
        let mut blocked = TCPNetworkEncoder::new(PartialPendingWriter {
            bytes: std::sync::Arc::default(),
            max_write: 1,
            pending_next: true,
        });
        blocked.set_compression((0, 4));
        let mut send = Box::pin(blocked.write_packet(Bytes::from_static(b"pending")));
        assert!(
            send.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );

        let mut output = Vec::new();
        let mut first = Vec::new();
        with_compressed(b"first", 4, |bytes| {
            drop(send);
            let mut nested = TCPNetworkEncoder::new(tokio::io::sink());
            nested.set_compression((0, 4));
            nested.frame_packet(b"second", &mut output)?;
            first.extend_from_slice(bytes);
            Ok(())
        })?;
        assert_eq!(decompress_zlib(&first, 5)?, b"first");
        let mut frame = output.as_slice();
        let len = decode_varint(&mut frame).map_err(|e| e.to_string())? as usize;
        assert_eq!(frame.len(), len);
        assert_eq!(decode_varint(&mut frame).map_err(|e| e.to_string())?, 6);
        assert_eq!(decompress_zlib(frame, 6)?, b"second");
        Ok(())
    }

    #[test]
    fn short_frames_keep_the_length_prefix_and_compression_boundary()
    -> Result<(), Box<dyn std::error::Error>> {
        for threshold in [None, Some(1), Some(126), Some(127), Some(128), Some(256)] {
            let mut encoder = TCPNetworkEncoder::new(tokio::io::sink());
            if let Some(minimum) = threshold {
                encoder.set_compression((minimum, 4));
            }
            let mut output = vec![99];
            for len in [0usize, 1, 2, 7, 125, 126, 127, 128, 129] {
                let start = output.len();
                let data = vec![42; len];
                encoder.frame_packet(&data, &mut output)?;
                assert_eq!(output[0], 99);
                let mut frame = &output[start..];
                let length = decode_varint(&mut frame).map_err(|e| e.to_string())? as usize;
                assert_eq!(frame.len(), length);
                if let Some(minimum) = threshold {
                    let raw = decode_varint(&mut frame).map_err(|e| e.to_string())? as usize;
                    if len >= minimum {
                        assert_eq!(raw, len);
                        assert_eq!(decompress_zlib(frame, raw)?, data);
                        continue;
                    }
                    assert_eq!(raw, 0);
                }
                assert_eq!(frame, data);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn encode_small_payload_no_compression() -> Result<(), Box<dyn std::error::Error>> {
        // Create a CStatusResponse packet with small payload
        let packet = CStatusResponse::new(String::from("Hi"));

        // Build the packet with compression enabled
        // Compression threshold is set to a value higher than payload length
        let packet_bytes = build_packet_with_encoder(&packet, Some((10, 6)), None).await?;

        // Decode the packet manually to verify that it was not compressed
        let mut buffer = &packet_bytes[..];

        // Read packet length VarInt
        let packet_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            packet_length as usize,
            buffer.len(),
            "Packet length mismatch"
        );

        // Read data length VarInt (should be 0 indicating no compression)
        let data_length = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            data_length, 0,
            "Data length should be 0 indicating no compression"
        );

        // Read packet ID VarInt
        let decoded_packet_id = decode_varint(&mut buffer).map_err(|e| e.to_string())?;
        assert_eq!(
            decoded_packet_id,
            CStatusResponse::to_id(JavaMinecraftVersion::V_1_21_11)
        );

        // Remaining buffer is the payload
        let mut expected_payload = Vec::new();
        packet.write_packet_data(&mut expected_payload, &JavaMinecraftVersion::V_1_21_11)?;

        assert_eq!(buffer, expected_payload);
        Ok(())
    }

    /// A downstream writer that alternates Pending and short successful writes.
    /// The encoder must keep the entire encrypted frame alive across all retries.
    struct PartialPendingWriter {
        bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        max_write: usize,
        pending_next: bool,
    }

    impl AsyncWrite for PartialPendingWriter {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.pending_next {
                self.pending_next = false;
                cx.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            self.pending_next = true;
            let len = buf.len().min(self.max_write);
            self.bytes.lock().unwrap().extend_from_slice(&buf[..len]);
            std::task::Poll::Ready(Ok(len))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn encrypted_frames_keep_cipher_state_through_partial_pending_writes() {
        let key = [0x35; 16];
        let mut first: Vec<u8> = (0..50_000).map(|i| (i % 251) as u8).collect();
        let mut second: Vec<u8> = (0..3_000).map(|i| (i % 197) as u8).collect();
        let shared: Vec<u8> = (0..70_111).map(|i| (i % 239) as u8).collect();
        let first_len = first.len();
        let mut expected = first.clone();
        expected.extend_from_slice(&shared);
        expected.extend_from_slice(&second);
        Aes128Cfb8Enc::new_from_slices(&key, &key)
            .unwrap()
            .encrypt(&mut expected);

        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut encoder = TCPNetworkEncoder::new(PartialPendingWriter {
            bytes: bytes.clone(),
            max_write: 137,
            pending_next: true,
        });
        encoder.set_encryption(&key, &key).unwrap();
        encoder.write_frame(&mut first).await.unwrap();
        encoder.flush().await.unwrap();
        encoder.write_shared_frames(&shared).await.unwrap();
        assert!(encoder.set_encryption(&key, &key).is_err());
        encoder.write_frame(&mut second).await.unwrap();
        encoder.flush().await.unwrap();

        assert_eq!(first.as_slice(), &expected[..first_len]);
        assert_eq!(second.as_slice(), &expected[first_len + shared.len()..]);
        let mut other = Vec::new();
        let mut peer = TCPNetworkEncoder::new(&mut other);
        let peer_key = [0x19; 16];
        peer.set_encryption(&peer_key, &peer_key).unwrap();
        peer.write_shared_frames(&shared).await.unwrap();
        let mut standalone = shared.clone();
        Aes128Cfb8Enc::new_from_slices(&peer_key, &peer_key)
            .unwrap()
            .encrypt(&mut standalone);
        assert_eq!(standalone, other);
        assert_eq!(*bytes.lock().unwrap(), expected);
    }

    #[tokio::test]
    async fn buffered_plaintext_is_flushed_before_encryption_activation() {
        let key = [0x59; 16];
        let mut output = Vec::new();
        let mut encoder =
            TCPNetworkEncoder::new(tokio::io::BufWriter::with_capacity(256, &mut output));

        let mut plaintext = vec![1, 2, 3, 4, 5];
        encoder.write_frame(&mut plaintext).await.unwrap();
        // Before flush the plaintext remains only in the outer BufWriter.
        encoder.flush().await.unwrap();
        encoder.set_encryption(&key, &key).unwrap();
        let mut encrypted = vec![6, 7, 8, 9, 10];
        encoder.write_frame(&mut encrypted).await.unwrap();
        encoder.flush().await.unwrap();

        let mut expected_encrypted = vec![6, 7, 8, 9, 10];
        Aes128Cfb8Enc::new_from_slices(&key, &key)
            .unwrap()
            .encrypt(&mut expected_encrypted);
        drop(encoder);
        assert_eq!(&output[..5], &[1, 2, 3, 4, 5]);
        assert_eq!(&output[5..], expected_encrypted);
    }

    #[tokio::test]
    async fn encrypted_frame_write_zero_is_reported() {
        let key = [0x13; 16];
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut encoder = TCPNetworkEncoder::new(PartialPendingWriter {
            bytes,
            max_write: 0,
            pending_next: false,
        });
        encoder.set_encryption(&key, &key).unwrap();
        let mut frame = vec![1, 2, 3];
        let result = encoder.write_frame(&mut frame).await;
        assert!(result.is_err());
    }
}
