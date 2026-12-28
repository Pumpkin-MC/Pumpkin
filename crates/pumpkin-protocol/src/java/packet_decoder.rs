use std::io::{self, Cursor, Read};

use aes::cipher::KeyIvInit;
use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::{
    Aes128Cfb8Dec, CompressionThreshold, MAX_PACKET_DATA_SIZE, MAX_PACKET_SIZE, PacketDecodeError,
    RawPacket, ReadingError, StreamDecryptor, VarInt,
};

// decrypt -> decompress -> raw

pub enum DecryptionReader<R: AsyncRead + Unpin> {
    Decrypt(Box<StreamDecryptor<R>>),
    None(R),
}

impl<R: AsyncRead + Unpin> DecryptionReader<R> {
    #[must_use]
    pub fn upgrade(self, cipher: Aes128Cfb8Dec) -> Self {
        match self {
            Self::None(stream) => Self::Decrypt(Box::new(StreamDecryptor::new(cipher, stream))),
            Self::Decrypt(_) => self,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for DecryptionReader<R> {
    #[inline]
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Decrypt(reader) => {
                let reader = std::pin::Pin::new(reader);
                reader.poll_read(cx, buf)
            }
            Self::None(reader) => {
                let reader = std::pin::Pin::new(reader);
                reader.poll_read(cx, buf)
            }
        }
    }
}

/// Decoder: Client -> Server
/// Supports `ZLib` decoding/decompression
/// Supports Aes128 Encryption
pub struct TCPNetworkDecoder<R: AsyncRead + Unpin> {
    reader: Option<DecryptionReader<R>>,
    compression: Option<CompressionThreshold>,
    prefetched: Cursor<Vec<u8>>,
    payload_scratch: BytesMut,
    compressed_scratch: Vec<u8>,
}

impl<R: AsyncRead + Unpin> TCPNetworkDecoder<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: Some(DecryptionReader::None(reader)),
            compression: None,
            prefetched: Cursor::default(),
            payload_scratch: BytesMut::new(),
            compressed_scratch: Vec::new(),
        }
    }

    pub const fn set_compression(&mut self, threshold: CompressionThreshold) {
        self.compression = Some(threshold);
    }

    pub const fn reader_mut(&mut self) -> Option<&mut DecryptionReader<R>> {
        self.reader.as_mut()
    }

    /// NOTE: Encryption can only be set; a minecraft stream cannot go back to being unencrypted
    pub fn set_encryption(
        &mut self,
        key: &[u8; 16],
        iv: &[u8; 16],
    ) -> Result<(), PacketDecodeError> {
        if matches!(self.reader, Some(DecryptionReader::Decrypt(_))) {
            return Err(PacketDecodeError::Message(
                "Encryption already enabled".into(),
            ));
        }
        let cipher = Aes128Cfb8Dec::new_from_slices(key, iv)
            .map_err(|_| PacketDecodeError::Message("Invalid key".into()))?;

        if let Some(reader) = self.reader.take() {
            self.reader = Some(reader.upgrade(cipher));
        }
        Ok(())
    }

    /// Detects EOF while retaining bytes for later decoding when this future is cancelled.
    pub async fn prefetch_until_disconnect(&mut self, limit: usize) -> io::Result<()> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| io::Error::other("Reader missing"))?;
        let mut buffer = [0; 8192];
        loop {
            let available = limit
                .saturating_sub(self.prefetched.get_ref().len())
                .min(buffer.len());
            if available == 0 {
                if reader.read(&mut buffer[..1]).await? == 0 {
                    return Ok(());
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Too much data before admission",
                ));
            }
            let read = reader.read(&mut buffer[..available]).await?;
            if read == 0 {
                return Ok(());
            }
            self.prefetched.get_mut().extend_from_slice(&buffer[..read]);
        }
    }

    /// Reads the next packet.
    ///
    /// Not cancel safe: dropping the future inside a packet loses the bytes already read.
    #[expect(clippy::too_many_lines)]
    pub async fn get_raw_packet(&mut self) -> Result<RawPacket, PacketDecodeError> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| PacketDecodeError::Message("Reader missing".into()))?;
        if !self.prefetched.get_ref().is_empty()
            && self.prefetched.position() == self.prefetched.get_ref().len() as u64
        {
            self.prefetched = Cursor::default();
        }
        let mut reader = AsyncReadExt::chain(&mut self.prefetched, reader);

        let packet_len = VarInt::decode_async(&mut reader)
            .await
            .map_err(|err| match err {
                ReadingError::CleanEOF(_) => PacketDecodeError::ConnectionClosed,
                err => PacketDecodeError::MalformedLength(err.to_string()),
            })?;

        let packet_len = packet_len.0 as u64;

        if !(0..=MAX_PACKET_SIZE).contains(&packet_len) {
            Err(PacketDecodeError::OutOfBounds)?;
        }

        let mut bounded_reader = reader.take(packet_len);

        if let Some(threshold) = self.compression {
            let decompressed_length = VarInt::decode_async(&mut bounded_reader).await?;
            let raw_packet_length = packet_len - decompressed_length.written_size() as u64;
            let decompressed_length = decompressed_length.0 as usize;

            if !(0..=MAX_PACKET_DATA_SIZE).contains(&decompressed_length) {
                Err(PacketDecodeError::TooLong)?;
            }

            if decompressed_length > 0 {
                self.compressed_scratch.clear();
                self.compressed_scratch.reserve(raw_packet_length as usize);
                bounded_reader
                    .read_to_end(&mut self.compressed_scratch)
                    .await
                    .map_err(|err| PacketDecodeError::FailedDecompression(err.to_string()))?;

                self.payload_scratch.clear();
                self.payload_scratch.reserve(decompressed_length);
                let mut decoder = flate2::read::ZlibDecoder::new(&self.compressed_scratch[..])
                    .take(decompressed_length as u64 + 1);

                let mut temp_buf = [0u8; 8192];
                loop {
                    let n = decoder
                        .read(&mut temp_buf)
                        .map_err(|err| PacketDecodeError::FailedDecompression(err.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    self.payload_scratch.extend_from_slice(&temp_buf[..n]);
                }

                if self.payload_scratch.len() != decompressed_length {
                    return Err(PacketDecodeError::FailedDecompression(format!(
                        "Declared decompressed length {decompressed_length} but decoded {} bytes",
                        self.payload_scratch.len()
                    )));
                }

                let mut cursor = std::io::Cursor::new(&self.payload_scratch[..]);
                let packet_id = VarInt::decode(&mut cursor)
                    .map_err(|_| PacketDecodeError::DecodeID)?
                    .0;
                let packet_id_len = cursor.position() as usize;

                let _ = self.payload_scratch.split_to(packet_id_len);
                let payload = self
                    .payload_scratch
                    .split_to(self.payload_scratch.len())
                    .freeze();

                return Ok(RawPacket {
                    id: packet_id,
                    payload,
                });
            }

            // Validate that we are not less than the compression threshold
            if raw_packet_length > threshold as u64 {
                Err(PacketDecodeError::NotCompressed)?;
            }

            let packet_id = VarInt::decode_async(&mut bounded_reader)
                .await
                .map_err(|_| PacketDecodeError::DecodeID)?
                .0;
            let packet_id_len = VarInt(packet_id).written_size();

            let payload_len_hint = (raw_packet_length as usize).saturating_sub(packet_id_len);
            self.payload_scratch.clear();
            self.payload_scratch.reserve(payload_len_hint);

            let mut total_read = 0;
            while total_read < payload_len_hint {
                let bytes_read = bounded_reader
                    .read_buf(&mut self.payload_scratch)
                    .await
                    .map_err(|err| PacketDecodeError::FailedDecompression(err.to_string()))?;
                if bytes_read == 0 {
                    break;
                }
                total_read += bytes_read;
            }

            let payload = self
                .payload_scratch
                .split_to(self.payload_scratch.len())
                .freeze();

            return Ok(RawPacket {
                id: packet_id,
                payload,
            });
        }

        let packet_id = VarInt::decode_async(&mut bounded_reader)
            .await
            .map_err(|_| PacketDecodeError::DecodeID)?
            .0;
        let packet_id_len = VarInt(packet_id).written_size();

        let payload_len_hint = (packet_len as usize).saturating_sub(packet_id_len);
        self.payload_scratch.clear();
        self.payload_scratch.reserve(payload_len_hint);

        let mut total_read = 0;
        while total_read < payload_len_hint {
            let bytes_read = bounded_reader
                .read_buf(&mut self.payload_scratch)
                .await
                .map_err(|err| PacketDecodeError::FailedDecompression(err.to_string()))?;
            if bytes_read == 0 {
                break;
            }
            total_read += bytes_read;
        }

        let payload = self
            .payload_scratch
            .split_to(self.payload_scratch.len())
            .freeze();

        Ok(RawPacket {
            id: packet_id,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {

    use std::io::Write;

    use crate::ser::NetworkWriteExt;

    use super::*;
    use aes::Aes128;
    use cfb8::Encryptor as Cfb8Encryptor;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    /// Helper function to compress data using libdeflater's Zlib compressor
    fn compress_zlib(data: &[u8]) -> Result<Vec<u8>, std::io::Error> {
        let mut compressed = Vec::new();
        ZlibEncoder::new(&mut compressed, Compression::default()).write_all(data)?;
        Ok(compressed)
    }

    /// Helper function to encrypt data using AES-128 CFB-8 mode
    fn encrypt_aes128(
        data: &mut [u8],
        key: &[u8; 16],
        iv: &[u8; 16],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut encryptor =
            Cfb8Encryptor::<Aes128>::new_from_slices(key, iv).map_err(|_| "Invalid key/iv")?;
        encryptor.encrypt(data);
        Ok(())
    }

    /// Helper function to build a packet with optional compression and encryption
    fn build_packet(
        packet_id: i32,
        payload: &[u8],
        compress: bool,
        key: Option<&[u8; 16]>,
        iv: Option<&[u8; 16]>,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut buffer = Vec::new();

        if compress {
            // Create a buffer that includes `packet_id_varint` and payload
            let mut data_to_compress = Vec::new();
            let packet_id_varint = VarInt(packet_id);
            data_to_compress.write_var_int(&packet_id_varint)?;
            data_to_compress.write_slice(payload)?;

            // Compress the combined data
            let compressed_payload = compress_zlib(&data_to_compress)?;
            let data_len = data_to_compress.len() as i32; // 1 + payload.len()
            let data_len_varint = VarInt(data_len);
            buffer.write_var_int(&data_len_varint)?;
            buffer.write_slice(&compressed_payload)?;
        } else {
            // No compression; `data_len` is payload length
            let packet_id_varint = VarInt(packet_id);
            buffer.write_var_int(&packet_id_varint)?;
            buffer.write_slice(payload)?;
        }

        // Calculate packet length: length of buffer
        let packet_len = buffer.len() as i32;
        let packet_len_varint = VarInt(packet_len);
        let mut packet_length_encoded = Vec::new();
        packet_len_varint.encode(&mut packet_length_encoded)?;

        // Create a new buffer for the entire packet
        let mut packet = Vec::new();
        packet.extend_from_slice(&packet_length_encoded);
        packet.extend_from_slice(&buffer);

        // Encrypt if key and IV are provided.
        if let (Some(k), Some(v)) = (key, iv) {
            encrypt_aes128(&mut packet, k, v)?;
        }
        Ok(packet)
    }

    #[tokio::test]
    async fn cancelled_admission_prefetch_preserves_partial_encrypted_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt;

        let key = [42; 16];
        let raw = build_packet(42, b"early packet", false, Some(&key), Some(&key))?;
        let (mut writer, reader) = tokio::io::duplex(64);
        let mut decoder = TCPNetworkDecoder::new(reader);
        decoder.set_encryption(&key, &key)?;
        writer.write_all(&raw[..2]).await?;
        // The admission verdict arrives in the middle of an encrypted frame.
        tokio::select! {
            biased;
            result = decoder.prefetch_until_disconnect(64) => panic!("unexpected disconnect: {result:?}"),
            () = std::future::ready(()) => {}
        }
        writer.write_all(&raw[2..]).await?;
        let packet = decoder.get_raw_packet().await?;
        assert_eq!(packet.id, 42);
        assert_eq!(packet.payload.as_ref(), b"early packet");
        Ok(())
    }

    #[tokio::test]
    async fn admission_prefetch_accepts_exact_limit_and_rejects_overflow()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt;

        let (mut writer, reader) = tokio::io::duplex(16);
        let mut decoder = TCPNetworkDecoder::new(reader);
        writer.write_all(&[1; 8]).await?;
        let mut prefetch = std::pin::pin!(decoder.prefetch_until_disconnect(8));
        tokio::select! {
            biased;
            result = &mut prefetch => panic!("exact limit must wait: {result:?}"),
            () = std::future::ready(()) => {}
        }
        writer.write_all(&[2]).await?;
        assert_eq!(
            prefetch.await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let (mut writer, reader) = tokio::io::duplex(16);
        let mut decoder = TCPNetworkDecoder::new(reader);
        writer.write_all(&[1; 8]).await?;
        writer.shutdown().await?;
        decoder.prefetch_until_disconnect(8).await?;
        Ok(())
    }

    /// Test decoding without compression and encryption
    #[tokio::test]
    async fn decode_without_compression_and_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 1, payload = "Hello"
        let packet_id = 1;
        let payload = b"Hello";

        // Build the packet without compression and encryption
        let packet = build_packet(packet_id, payload, false, None, None)?;

        // Initialize the decoder without compression and encryption
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());

        // Attempt to decode
        let raw_packet = decoder.get_raw_packet().await.map_err(|e| e.to_string())?;

        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding with compression
    #[tokio::test]
    async fn decode_with_compression() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 2, payload = "Hello, compressed world!"
        let packet_id = 2;
        let payload = b"Hello, compressed world!";

        // Build the packet with compression enabled
        let packet = build_packet(packet_id, payload, true, None, None)?;

        // Initialize the decoder with compression enabled
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());
        // Larger than payload
        decoder.set_compression(1000);

        // Attempt to decode
        let raw_packet = decoder.get_raw_packet().await.map_err(|e| e.to_string())?;

        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding with encryption
    #[tokio::test]
    async fn decode_with_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 3, payload = "Hello, encrypted world!"
        let packet_id = 3;
        let payload = b"Hello, encrypted world!";

        // Define encryption key and IV
        let key = [0x00u8; 16]; // Example key

        // Build the packet with encryption enabled (no compression)
        let packet = build_packet(packet_id, payload, false, Some(&key), Some(&key))?;

        // Initialize the decoder with encryption enabled
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());
        decoder
            .set_encryption(&key, &key)
            .map_err(|e| e.to_string())?;

        // Attempt to decode
        let raw_packet = decoder.get_raw_packet().await.map_err(|e| e.to_string())?;

        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding with both compression and encryption
    #[tokio::test]
    async fn decode_with_compression_and_encryption() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 4, payload = "Hello, compressed and encrypted world!"
        let packet_id = 4;
        let payload = b"Hello, compressed and encrypted world!";

        // Define encryption key and IV
        let key = [0x01u8; 16]; // Example key
        let iv = [0x01u8; 16]; // Example IV

        // Build the packet with both compression and encryption enabled
        let packet = build_packet(packet_id, payload, true, Some(&key), Some(&iv))?;

        // Initialize the decoder with both compression and encryption enabled
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());
        decoder.set_compression(1000);
        decoder
            .set_encryption(&key, &key)
            .map_err(|e| e.to_string())?;

        // Attempt to decode
        let raw_packet = decoder.get_raw_packet().await.map_err(|e| e.to_string())?;

        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding with invalid compressed data
    #[tokio::test]
    async fn decode_with_invalid_compressed_data() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 5, payload_len = 10, but compressed data is invalid
        let data_len = 10; // Expected decompressed size
        let invalid_compressed_data = vec![0xFF, 0xFF, 0xFF]; // Invalid Zlib data

        // Build the packet with compression enabled but invalid compressed data
        let mut buffer = Vec::new();
        let data_len_varint = VarInt(data_len);
        buffer.write_var_int(&data_len_varint)?;
        buffer.write_slice(&invalid_compressed_data)?;

        // Calculate packet length: VarInt(data_len) + invalid compressed data
        let packet_len = buffer.len() as i32;
        let packet_len_varint = VarInt(packet_len);

        // Create a new buffer for the entire packet
        let mut packet_buffer = Vec::new();
        packet_buffer.write_var_int(&packet_len_varint)?;
        packet_buffer.write_slice(&buffer)?;

        let packet_bytes = packet_buffer;

        // Initialize the decoder with compression enabled
        let mut decoder = TCPNetworkDecoder::new(&packet_bytes[..]);
        decoder.set_compression(1000);

        // Attempt to decode and expect a decompression error
        let result = decoder.get_raw_packet().await;

        assert!(result.is_err(), "This should have errored!");
        Ok(())
    }

    /// Test decoding with a zero-length packet
    #[tokio::test]
    async fn decode_with_zero_length_packet() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 7, payload = "" (empty)
        let packet_id = 7;
        let payload = b"";

        // Build the packet without compression and encryption
        let packet = build_packet(packet_id, payload, false, None, None)?;

        // Initialize the decoder without compression and encryption
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());

        // Attempt to decode and expect a read error
        let raw_packet = decoder.get_raw_packet().await.map_err(|e| e.to_string())?;
        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding with maximum length packet
    #[tokio::test]
    #[expect(clippy::print_stdout)]
    async fn decode_with_maximum_length_packet() -> Result<(), Box<dyn std::error::Error>> {
        // Sample packet data: packet_id = 8, payload = "A" repeated MAX_PACKET_SIZE times
        // Sample packet data: packet_id = 8, payload = "A" repeated (MAX_PACKET_SIZE - 1) times
        let packet_id = 8;
        let payload = vec![0x41u8; MAX_PACKET_SIZE as usize - 1]; // "A" repeated

        // Build the packet with compression enabled
        let packet = build_packet(packet_id, &payload, true, None, None)?;
        println!("Built packet (with compression, maximum length): {packet:?}");

        // Initialize the decoder with compression enabled
        let mut decoder = TCPNetworkDecoder::new(packet.as_slice());
        decoder.set_compression(MAX_PACKET_SIZE as usize + 1);

        // Attempt to decode
        let result = decoder.get_raw_packet().await;

        let raw_packet = result.map_err(|e| e.to_string())?;
        assert_eq!(raw_packet.id, packet_id);
        assert_eq!(raw_packet.payload.as_ref(), payload);
        Ok(())
    }

    /// Test decoding multiple packets sequentially to verify capacity is retained for zero allocation
    #[tokio::test]
    async fn decode_multiple_packets_zero_allocation() -> Result<(), Box<dyn std::error::Error>> {
        let packet1 = build_packet(1, b"Hello", false, None, None)?;
        let packet2 = build_packet(2, b"World", false, None, None)?;

        let mut stream = Vec::new();
        stream.extend_from_slice(&packet1);
        stream.extend_from_slice(&packet2);

        let mut decoder = TCPNetworkDecoder::new(stream.as_slice());

        let p1 = decoder.get_raw_packet().await?;
        assert_eq!(p1.id, 1);
        assert_eq!(p1.payload.as_ref(), b"Hello");
        drop(p1);

        let cap_after_p1 = decoder.payload_scratch.capacity();
        assert!(
            cap_after_p1 > 0,
            "Capacity should be allocated after first read"
        );

        let p2 = decoder.get_raw_packet().await?;
        assert_eq!(p2.id, 2);
        assert_eq!(p2.payload.as_ref(), b"World");
        drop(p2);

        let cap_after_p2 = decoder.payload_scratch.capacity();
        assert_eq!(
            cap_after_p2, cap_after_p1,
            "Buffer capacity should be retained and reused without new heap allocations"
        );
        Ok(())
    }
}
