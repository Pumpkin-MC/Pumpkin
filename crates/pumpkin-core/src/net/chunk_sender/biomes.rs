//! Packed biome palettes depend on noise samples from neighboring chunks.

use super::{Arc, CachedChunkBiomeResolver, FxHashMap, VecDeque};
use crate::net::java::chunk_data::level_chunk::PackedBiomes;
use std::sync::{Mutex, OnceLock, PoisonError};

use pumpkin_world::chunk_system::ChunkPos;

// Cached samples and palettes let encoders finish after eviction without keeping chunks loaded.
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;

struct BiomeCacheEntry {
    input: CachedChunkBiomeResolver,
    packed: OnceLock<Option<Arc<PackedBiomes>>>,
}

#[derive(Default)]
struct BiomeCacheData {
    by_pos: FxHashMap<ChunkPos, (Arc<BiomeCacheEntry>, usize)>,
    order: VecDeque<ChunkPos>,
    bytes: usize,
}

impl BiomeCacheData {
    fn trim(&mut self) {
        while self.bytes > CACHE_BYTES || self.by_pos.len() > MAX_ENTRIES {
            let Some(pos) = self.order.pop_front() else {
                break;
            };
            if let Some((_, size)) = self.by_pos.remove(&pos) {
                self.bytes -= size;
            }
        }
    }

    fn find(&mut self, pos: ChunkPos, input: CachedChunkBiomeResolver) -> Arc<BiomeCacheEntry> {
        if let Some((existing, _)) = self.by_pos.get(&pos)
            && existing.input == input
        {
            return existing.clone();
        }
        let size = input.size();
        let entry = Arc::new(BiomeCacheEntry {
            input,
            packed: OnceLock::new(),
        });
        if let Some((_, old)) = self.by_pos.insert(pos, (entry.clone(), size)) {
            self.bytes -= old;
        } else {
            self.order.push_back(pos);
        }
        self.bytes += size;
        self.trim();
        entry
    }
}

#[derive(Default)]
pub(super) struct BiomeCache(Mutex<BiomeCacheData>);

impl BiomeCache {
    pub(super) fn get(
        &self,
        pos: ChunkPos,
        input: CachedChunkBiomeResolver,
    ) -> Option<Arc<PackedBiomes>> {
        let entry = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .find(pos, input);
        // The resolver owns its samples, so interpolation needs no chunk locks or Rayon jobs.
        entry
            .packed
            .get_or_init(|| {
                let packed = PackedBiomes::encode(&entry.input.fill_sections()).ok()?;
                let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((current, size)) = entries.by_pos.get_mut(&pos)
                    && Arc::ptr_eq(current, &entry)
                {
                    *size += packed.size();
                    entries.bytes += packed.size();
                    entries.trim();
                }
                Some(Arc::new(packed))
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ChunkData, DashMap};
    use super::*;

    #[test]
    fn biome_cache_reuses_equal_samples_and_evicts_old_entries() {
        let cache = BiomeCache::default();
        let input = |x, seed| {
            CachedChunkBiomeResolver::new(&ChunkData::empty(x, 0), &DashMap::default(), seed)
        };
        let pos = ChunkPos::new(0, 0);
        let first = cache.get(pos, input(0, 0)).unwrap();
        assert!(Arc::ptr_eq(&first, &cache.get(pos, input(0, 0)).unwrap()));
        let other = cache.get(pos, input(0, 1)).unwrap();
        assert!(!Arc::ptr_eq(&first, &other));
        for i in 1..=MAX_ENTRIES as i32 {
            cache.get(ChunkPos::new(i, 0), input(i, 0)).unwrap();
        }
        assert!(!Arc::ptr_eq(&other, &cache.get(pos, input(0, 1)).unwrap()));
        let entries = cache.0.lock().unwrap();
        assert!(entries.bytes <= CACHE_BYTES);
        assert_eq!(entries.order.len(), entries.by_pos.len());
        assert_eq!(entries.by_pos.len(), MAX_ENTRIES);
        assert_eq!(
            entries.bytes,
            entries
                .by_pos
                .values()
                .map(|(_, size)| *size)
                .sum::<usize>()
        );
    }

    #[test]
    fn mixed_biomes_respect_the_byte_limit_before_the_entry_limit() {
        let cache = BiomeCache::default();
        let chunk = ChunkData::empty(0, 0);
        for x in 0..4 {
            for y in 0..chunk.section.count * 4 {
                for z in 0..4 {
                    chunk
                        .section
                        .set_relative_biome(x, y, z, (16 * y + 4 * x + z) as u8);
                }
            }
        }
        let samples = || CachedChunkBiomeResolver::new(&chunk, &DashMap::default(), 0);
        let size = samples().size() + cache.get(ChunkPos::new(0, 0), samples()).unwrap().size();
        let count = CACHE_BYTES / size;
        assert!(count > 0 && count < MAX_ENTRIES);
        for x in 1..=count as i32 {
            cache.get(ChunkPos::new(x, 0), samples()).unwrap();
        }
        let entries = cache.0.lock().unwrap();
        assert_eq!(entries.order.len(), count);
        assert!(!entries.by_pos.contains_key(&ChunkPos::new(0, 0)));
        assert!(entries.bytes <= CACHE_BYTES);
    }
}
