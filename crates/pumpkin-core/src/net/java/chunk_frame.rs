//! Compression belongs to one encoded Java chunk snapshot. The connection's own
//! writer still frames plugin replacements and encrypts its private output buffer.

use bytes::Bytes;
use pumpkin_protocol::{
    CompressionLevel, CompressionThreshold, PacketEncodeError,
    java::packet_encoder::TCPNetworkEncoder,
};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::io::AsyncWrite;

use crate::net::MAX_PENDING_BYTES;

type Parameters = (CompressionThreshold, CompressionLevel);

// Across all worlds, retain at most one connection's worth of compressed data.
static RETAINED_BYTES: AtomicUsize = AtomicUsize::new(0);

struct CompressedFrame {
    parameters: Parameters,
    bytes: Box<[u8]>,
}

impl CompressedFrame {
    fn retain(parameters: Parameters, bytes: &[u8]) -> Option<Self> {
        RETAINED_BYTES
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes.len())
                    .filter(|&total| total <= MAX_PENDING_BYTES)
            })
            .ok()?;
        Some(Self {
            parameters,
            bytes: bytes.into(),
        })
    }
}

impl Drop for CompressedFrame {
    fn drop(&mut self) {
        RETAINED_BYTES.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct ChunkFrameSlot(OnceLock<Arc<ChunkFrame>>);

impl ChunkFrameSlot {
    pub fn subscribe(&self, data: &Bytes) -> Arc<ChunkFrame> {
        self.0
            .get_or_init(|| {
                Arc::new(ChunkFrame {
                    source: data.clone(),
                    claimed: AtomicBool::new(false),
                    compressed: OnceLock::new(),
                })
            })
            .clone()
    }
}

pub struct ChunkFrame {
    // Keep the allocation alive. Equal positions or packet IDs need not have the same view.
    source: Bytes,
    // A scheduling hint only. OnceLock still owns initialization and publication.
    claimed: AtomicBool,
    compressed: OnceLock<Option<CompressedFrame>>,
}

impl ChunkFrame {
    pub(super) fn in_progress(&self, data: &Bytes) -> bool {
        std::ptr::eq(self.source.as_ref(), data.as_ref())
            && self.compressed.get().is_none()
            && self.claimed.load(Ordering::Relaxed)
    }

    pub(super) fn prepare<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut TCPNetworkEncoder<W>,
        data: &Bytes,
        out: &mut Vec<u8>,
        budget: &mut usize,
    ) -> Result<(), PacketEncodeError> {
        if !std::ptr::eq(self.source.as_ref(), data.as_ref())
            || !writer.is_compressing_packet(data)
            || self.compressed.get().is_some()
            || data.len() > *budget
            || RETAINED_BYTES
                .load(Ordering::Relaxed)
                .saturating_add(data.len())
                > MAX_PENDING_BYTES
            || self.claimed.swap(true, Ordering::Relaxed)
        {
            return Ok(());
        }

        // Reuse the connection buffer as scratch. Only the ordered pass emits frames.
        let start = out.len();
        let result = self.append(writer, data, out, budget);
        out.truncate(start);
        result
    }

    pub fn append<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut TCPNetworkEncoder<W>,
        data: &Bytes,
        out: &mut Vec<u8>,
        budget: &mut usize,
    ) -> Result<(), PacketEncodeError> {
        // A non-compressing batch can run on Tokio. Only blocking workers may
        // enter the initializer or wait for another writer's compressor.
        let Some(parameters) = writer.compression_for_packet(data) else {
            return writer.frame_packet(data, out);
        };
        if !std::ptr::eq(self.source.as_ref(), data.as_ref()) {
            return writer.frame_packet(data, out);
        }

        let mut result = None;
        let cached = self.compressed.get_or_init(|| {
            self.claimed.store(true, Ordering::Relaxed);
            // The first writer already needs a private copy. Only retain its new
            // frame, never the other packets in this connection's batch.
            let start = out.len();
            let encoded = writer.frame_packet(data, out);
            let success = encoded.is_ok();
            result = Some(encoded);
            let bytes = &out[start..];
            if !success || bytes.len() > *budget {
                return None;
            }
            let frame = CompressedFrame::retain(parameters, bytes)?;
            *budget -= bytes.len();
            Some(frame)
        });
        if let Some(result) = result {
            return result;
        }
        if let Some(frame) = cached
            && frame.parameters == parameters
        {
            out.extend_from_slice(&frame.bytes);
            return Ok(());
        }
        writer.frame_packet(data, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;

    #[tokio::test]
    async fn anti_xray_concurrent_writers_share_only_the_plaintext_chunk()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = Bytes::from(vec![7; 4096]);
        let slot = ChunkFrameSlot::default();
        let first = slot.subscribe(&data);
        let second = slot.subscribe(&data);
        let compress = |chunk: &ChunkFrame, marker: u8| {
            let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
            writer.set_compression((data.len(), 4));
            let mut batch = Vec::new();
            writer.frame_packet(&Bytes::from(vec![marker]), &mut batch)?;
            let mut budget = data.len();
            chunk.append(&mut writer, &data, &mut batch, &mut budget)?;
            Ok::<_, PacketEncodeError>((batch, data.len() - budget))
        };
        let (a, b) = rayon::join(|| compress(&first, 1), || compress(&second, 2));
        let (a, b) = (a?, b?);
        // Only the initializing batch should pay for retained bytes.
        assert_ne!(a.1 == 0, b.1 == 0);
        assert_eq!(a.1 + b.1, a.0.len() - 3);
        for (marker, (mut batch, _)) in [(1, a), (2, b)] {
            let key = [marker; 16];
            let mut wire = Vec::new();
            let mut writer = TCPNetworkEncoder::new(&mut wire);
            writer.set_encryption(&key, &key)?;
            writer.write_frame(&mut batch).await?;
            let mut decoder = TCPNetworkDecoder::new(wire.as_slice());
            decoder.set_compression(data.len());
            decoder.set_encryption(&key, &key)?;
            assert_eq!(decoder.get_raw_packet().await?.id, i32::from(marker));
            let received = decoder.get_raw_packet().await?;
            assert_eq!(received.id, i32::from(data[0]));
            assert_eq!(received.payload.as_ref(), &data[1..]);
        }
        Ok(())
    }

    #[test]
    fn anti_xray_reuses_an_existing_frame_only_for_identical_inputs()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = Bytes::from(vec![6; 512]);
        let parameters = (256, 4);
        // Distinguish a cache hit from a second compression producing identical bytes.
        let marker = b"cached";
        let cached = CompressedFrame::retain(parameters, marker).ok_or("frame budget exhausted")?;
        let frame = ChunkFrame {
            source: data.clone(),
            claimed: AtomicBool::new(true),
            compressed: OnceLock::from(Some(cached)),
        };
        let replacement = Bytes::from(vec![7; data.len()]);
        for (packet, settings, hit) in [
            (&data, parameters, true),
            (&data, (128, 4), false),
            (&data, (256, 1), false),
            (&replacement, parameters, false),
            (&data.slice(1..), parameters, false),
        ] {
            let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
            writer.set_compression(settings);
            let mut actual = Vec::new();
            frame.append(&mut writer, packet, &mut actual, &mut 0)?;
            assert_eq!(actual == marker, hit);
        }
        Ok(())
    }

    #[test]
    fn anti_xray_preparation_keeps_the_prefix_and_skips_plugin_replacements()
    -> Result<(), PacketEncodeError> {
        let data = Bytes::from(vec![6; 4096]);
        let replacement = Bytes::from(vec![8; data.len()]);
        let frame = ChunkFrameSlot::default().subscribe(&data);
        let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
        writer.set_compression((256, 4));
        let mut budget = data.len();
        let mut out = vec![1, 2];
        frame.prepare(&mut writer, &replacement, &mut out, &mut budget)?;
        frame.prepare(&mut writer, &data, &mut out, &mut 0)?;
        assert!(frame.compressed.get().is_none());

        frame.prepare(&mut writer, &data, &mut out, &mut budget)?;
        assert_eq!(out, [1, 2]);
        let used = data.len() - budget;
        assert!(used > 0);
        let mut expected = out.clone();
        for packet in [&replacement, &data] {
            writer.frame_packet(packet, &mut expected)?;
            frame.append(&mut writer, packet, &mut out, &mut budget)?;
        }
        assert_eq!(out, expected);
        assert_eq!(data.len() - budget, used);
        Ok(())
    }

    #[test]
    fn anti_xray_framing_respects_compression_settings_and_memory_limits()
    -> Result<(), PacketEncodeError> {
        let data = Bytes::from(vec![6; 4096]);
        let slot = ChunkFrameSlot::default();
        let frame = slot.subscribe(&data);
        let mut writer = TCPNetworkEncoder::new(tokio::io::sink());
        writer.set_compression((1, 4));
        let mut budget = data.len();
        frame.append(&mut writer, &data, &mut Vec::new(), &mut budget)?;
        // The first writer may finish before the next player commits the same snapshot.
        assert!(budget < data.len());
        let second = slot.subscribe(&data);
        for settings in [None, Some((data.len() + 1, 4)), Some((1, 0)), Some((1, 4))] {
            let mut other = TCPNetworkEncoder::new(tokio::io::sink());
            if let Some(settings) = settings {
                other.set_compression(settings);
            }
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            other.frame_packet(&data, &mut expected)?;
            second.append(&mut other, &data, &mut actual, &mut budget)?;
            assert_eq!(actual, expected);
        }

        let limited = ChunkFrameSlot::default();
        let first = limited.subscribe(&data);
        let second = limited.subscribe(&data);
        let mut a = Vec::new();
        let mut b = Vec::new();
        first.append(&mut writer, &data, &mut a, &mut 0)?;
        second.append(&mut writer, &data, &mut b, &mut 0)?;
        assert_eq!(a, b);
        assert!(!a.is_empty());
        assert!(first.compressed.get().is_some_and(Option::is_none));
        Ok(())
    }
}
