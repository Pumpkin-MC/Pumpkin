//! Biome edits and newly loaded neighbors can invalidate a packet within the same tick.

use super::{
    Arc, CachedChunkBiomeResolver, ChunkData, DashMap, FxBuildHasher, PreparedBatch, SyncChunk,
    Weak,
};
use std::sync::atomic::Ordering;

use pumpkin_world::chunk_system::ChunkPos;
type LoadedChunks = DashMap<ChunkPos, SyncChunk, FxBuildHasher>;
type NeighbourRevision = (Weak<ChunkData>, u64);

#[derive(PartialEq, Eq)]
pub struct TerrainRevision {
    blocks: u64,
    biomes: u64,
    pending: u64,
    block_entities: u64,
}

impl TerrainRevision {
    pub fn of(chunk: &ChunkData) -> Self {
        Self {
            blocks: chunk.section.block_revision(),
            biomes: chunk.section.biome_revision(),
            pending: chunk.pending_block_entities.revision(),
            block_entities: chunk.block_entity_snapshot_revision.load(Ordering::Acquire),
        }
    }
}

pub(super) struct ChunkPacketSources {
    loaded: Weak<LoadedChunks>,
    seed: i64,
    skylight: bool,
    terrain: TerrainRevision,
    light: u64,
    height: u64,
    neighbours: Vec<(ChunkPos, Option<NeighbourRevision>)>,
}

impl ChunkPacketSources {
    pub(super) fn capture(
        batch: &PreparedBatch,
        chunk: &ChunkData,
    ) -> (Self, CachedChunkBiomeResolver) {
        let mut sources = Self {
            loaded: Arc::downgrade(&batch.loaded_chunks),
            seed: batch.biome_zoom_seed,
            skylight: batch.has_skylight,
            terrain: TerrainRevision::of(chunk),
            light: chunk.light_engine.revision(),
            height: chunk.heightmap.revision(),
            neighbours: Vec::with_capacity(8),
        };
        let input = CachedChunkBiomeResolver::from_neighbours(chunk, sources.seed, |pos| {
            let neighbour = batch
                .loaded_chunks
                .get(&pos)
                .map(|found| found.value().clone());
            let stamp = neighbour
                .as_ref()
                .map(|source| (Arc::downgrade(source), source.section.biome_revision()));
            sources.neighbours.push((pos, stamp));
            neighbour
        });
        (sources, input)
    }

    pub(super) fn matches(&self, batch: &PreparedBatch) -> bool {
        self.seed == batch.biome_zoom_seed
            && self.skylight == batch.has_skylight
            && std::ptr::eq(self.loaded.as_ptr(), Arc::as_ptr(&batch.loaded_chunks))
    }

    // The caller may hold the queue lock. Only read revision counters here.
    pub(super) fn same_chunk(&self, chunk: &ChunkData) -> bool {
        TerrainRevision::of(chunk) == self.terrain
            && chunk.light_engine.revision() == self.light
            && chunk.heightmap.revision() == self.height
    }

    pub(super) fn current(&self, chunk: &ChunkData) -> bool {
        if !self.same_chunk(chunk) {
            return false;
        }
        let Some(loaded) = self.loaded.upgrade() else {
            return false;
        };
        self.neighbours
            .iter()
            .all(|(pos, recorded)| match (recorded, loaded.get(pos)) {
                (None, None) => true,
                (Some((source, revision)), Some(current)) => {
                    std::ptr::eq(source.as_ptr(), Arc::as_ptr(current.value()))
                        && current.section.biome_revision() == *revision
                }
                _ => false,
            })
    }
}
