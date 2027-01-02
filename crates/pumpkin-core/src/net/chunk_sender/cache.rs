//! Players share encoded chunks for one world tick. Only the biome cache carries over.

use super::biomes::BiomeCache;
use super::{
    Arc, DashMap, EncodedChunk, FxBuildHasher, Instant, PreparedBatch, PreparedChunk, Vector2,
};
use std::sync::{Mutex, PoisonError};

type ChunkPacketSlot = Arc<Mutex<Option<EncodedChunk>>>;

#[derive(Default)]
pub struct ChunkEncodeCache {
    current: Mutex<Arc<ChunkPackets>>,
}

impl ChunkEncodeCache {
    pub(crate) fn packets(&self) -> Arc<ChunkPackets> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn clear(&self) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(chunk_packets) = Arc::get_mut(&mut current) {
            chunk_packets.chunks.clear();
        } else {
            *current = Arc::new(ChunkPackets {
                biomes: current.biomes.clone(),
                chunks: DashMap::default(),
            });
        }
    }
}

#[derive(Default)]
pub struct ChunkPackets {
    chunks: DashMap<Vector2<i32>, ChunkPacketSlot, FxBuildHasher>,
    biomes: Arc<BiomeCache>,
}

impl ChunkPackets {
    fn cached(&self, batch: &PreparedBatch, candidate: &PreparedChunk) -> Option<EncodedChunk> {
        let slot = self.chunks.get(&candidate.position)?.value().clone();
        let encoded = slot.try_lock().ok()?.clone()?;
        encoded.fits(batch, candidate).then_some(encoded)
    }

    fn late(batch: &PreparedBatch, deadline: Option<Instant>) -> bool {
        batch.chunks.len() > 1 && deadline.is_some_and(|due| Instant::now() >= due)
    }

    /// Limits the batch before plugins can cancel individual chunks.
    pub(crate) fn limit_batch(&self, batch: &mut PreparedBatch, deadline: Option<Instant>) {
        if Self::late(batch, deadline)
            && let Some(index) = batch
                .chunks
                .iter()
                .enumerate()
                .skip(1)
                .find_map(|(i, candidate)| self.cached(batch, candidate).is_none().then_some(i))
        {
            batch.chunks.truncate(index);
        }
    }

    /// After the deadline, encode the nearest chunk and reuse consecutive cache hits.
    /// Deferred chunks keep their retry budget.
    pub(crate) fn encode_ready(
        &self,
        batch: &mut PreparedBatch,
        deadline: Option<Instant>,
    ) -> Vec<EncodedChunk> {
        if !Self::late(batch, deadline) {
            return self.encode(batch);
        }
        let mut packets = Vec::with_capacity(batch.chunks.len());
        packets.extend(self.encode_one(batch, &batch.chunks[0]));
        let first = packets.len();
        packets.extend(
            batch.chunks[1..]
                .iter()
                .map_while(|chunk| self.cached(batch, chunk)),
        );
        batch.chunks.truncate(1 + packets.len() - first);
        packets
    }

    pub(crate) fn encode(&self, batch: &PreparedBatch) -> Vec<EncodedChunk> {
        super::encode_ordered(
            batch,
            |candidate| self.cached(batch, candidate),
            |candidate| self.encode_one(batch, candidate),
        )
    }

    fn encode_one(&self, batch: &PreparedBatch, candidate: &PreparedChunk) -> Option<EncodedChunk> {
        // Release the map guard before waiting so other chunk positions can encode in parallel.
        let slot = self.chunks.entry(candidate.position).or_default().clone();
        let mut result = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = &*result
            && hit.fits(batch, candidate)
        {
            return Some(hit.clone());
        }
        *result = EncodedChunk::encode(batch, candidate, Some(&self.biomes));
        result.clone()
    }
}
