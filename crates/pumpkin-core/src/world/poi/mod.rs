//! Point of interest scans and village lookups on `World`.

pub mod poi_scan;

use crate::world::World;
use pumpkin_data::poi_type::PoiType;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::chunk_system::ChunkPos;
use pumpkin_world::poi::{PoiStorage, SectionPos};
use std::sync::Arc;

impl World {
    pub(in crate::world) fn take_poi_chunks(
        &self,
        deferred: &pumpkin_world::region::DeferredRegions,
    ) -> Vec<(ChunkPos, Arc<ChunkData>)> {
        let mut chunks = Vec::new();
        // Retry each postponed scan at most once. Weak references let the
        // chunk unload while its region is busy.
        let retries =
            (0..self.pending_poi_scans.len()).filter_map(|_| self.pending_poi_scans.pop());
        for (pos, chunk) in retries
            .take(poi_scan::MAX_CHUNKS_PER_TICK)
            .chain(self.poi_chunk_receiver.try_iter())
            .take(poi_scan::MAX_CHUNKS_PER_TICK * 2)
        {
            if deferred.contains_chunk(pos) {
                self.pending_poi_scans.push((pos, chunk));
            } else if let Some(chunk) = chunk.upgrade() {
                chunks.push((pos, chunk));
                if chunks.len() == poi_scan::MAX_CHUNKS_PER_TICK {
                    break;
                }
            }
        }
        chunks
    }

    pub(in crate::world) fn scan_poi_chunks(&self, chunks: Vec<(ChunkPos, Arc<ChunkData>)>) {
        let mut storage = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, chunk) in chunks {
            if let Some(current) = self.level.loaded_chunks.get(&pos)
                && Arc::ptr_eq(current.value(), &chunk)
            {
                poi_scan::scan_chunk(&mut storage, &chunk);
            }
        }
        if storage.has_any_poi() {
            self.mark_poi_active();
        }
    }

    pub fn sections_to_village(&self, section: SectionPos) -> i32 {
        self.portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sections_to_village(section)
    }

    pub fn is_close_to_village(&self, pos: &BlockPos, section_distance: i32) -> bool {
        section_distance <= PoiStorage::MAX_VILLAGE_DISTANCE
            && self.sections_to_village(SectionPos::of(pos)) <= section_distance
    }

    pub fn is_village(&self, pos: &BlockPos) -> bool {
        self.is_close_to_village(pos, 1)
    }

    pub(in crate::world) fn index_test_instance_pois(&self, chunk_pos: Vector2<i32>) {
        let positions = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter_map(|(pos, nbt)| {
                        (nbt.get_string("id")
                            == Some(
                                crate::block::entities::test_instance_block::TestInstanceBlockBlockEntity::ID,
                            ))
                        .then_some(*pos)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if positions.is_empty() {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in positions {
            poi.add_poi(pos, PoiType::TestInstance);
        }
        self.mark_poi_active();
    }
}
