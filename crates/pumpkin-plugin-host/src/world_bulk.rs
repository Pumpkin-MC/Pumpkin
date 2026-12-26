use crate::common::BlockPos;
use pumpkin_core::world::World as CoreWorld;
use pumpkin_macros::api;
use pumpkin_util::math::{position::BlockPos as InternalBlockPos, vector2::Vector2};
use pumpkin_world::{
    chunk::{CHUNK_WIDTH, ChunkData, palette::BlockPalette},
    level::SyncChunk,
};
use std::sync::Arc;

pub const API_INTERFACE: &str = "world";

const MAX_REGION_VOLUME: usize = 1 << 20;
const MAX_REGION_CHUNKS: usize = 64;

/// Represents a rectangular region of block states and block entity indices.
///
/// Block indices are calculated as `index = x + size_x * (z + size_z * y)`.
/// Coordinates are relative to the minimum corner of the region.
/// Each dimension is calculated as `max - min` along its respective axis.
/// `min` must be strictly less than `max` on every axis.
///
/// The region must contain at most 1,048,576 blocks and intersect at most 64 chunks.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct BlockRegion {
    /// Inclusive minimum corner in absolute world coordinates.
    pub min: BlockPos,
    /// Exclusive maximum corner in absolute world coordinates.
    pub max: BlockPos,
    /// Dense array of block state IDs, ordered X fastest, then Z, then Y.
    /// The length must equal the region volume.
    pub states: Vec<u16>,
    /// Indices into `states` at which block entities are present, in strictly increasing order.
    pub block_entities: Vec<u32>,
}

/// Represents a single block state change within a region.
#[api(since = "0.3.0")]
#[derive(Clone, Copy)]
pub struct BlockChange {
    /// Flattened index into the region using the same ordering as `BlockRegion.states`.
    pub index: u32,
    /// New block state ID.
    pub state: u16,
}

/// Represents a sparse collection of block state changes within a region.
///
/// The same bounds and size constraints as `BlockRegion` apply.
/// A diff may contain at most 65,536 changes. Each index must be unique
/// and smaller than the region volume. The host rejects the entire diff
/// before applying any changes if any of these constraints are violated.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct BlockDiff {
    /// Inclusive minimum corner in absolute world coordinates.
    pub min: BlockPos,
    /// Exclusive maximum corner in absolute world coordinates.
    pub max: BlockPos,
    /// Sparse list of individual block state changes.
    pub changes: Vec<BlockChange>,
}

impl BlockRegion {
    /// Returns the flattened index of an absolute position inside this region.
    /// The caller must ensure the position is within bounds.
    const fn index_of(&self, x: i32, y: i32, z: i32) -> usize {
        let dx = (self.max.x - self.min.x) as usize;
        let dz = (self.max.z - self.min.z) as usize;

        let x = (x - self.min.x) as usize;
        let y = (y - self.min.y) as usize;
        let z = (z - self.min.z) as usize;

        x + dx * (z + dz * y)
    }

    /// Copies block state IDs from the portion of the chunk intersecting this region.
    fn copy_chunk_states(
        &mut self,
        chunk: &ChunkData,
        sections: &[BlockPalette],
    ) -> Result<(), String> {
        let width = CHUNK_WIDTH as i32;
        let origin_x = chunk.x * width;
        let origin_z = chunk.z * width;

        let start_x = self.min.x.max(origin_x);
        let start_z = self.min.z.max(origin_z);

        let end_x = self.max.x.min(origin_x + width);
        let end_z = self.max.z.min(origin_z + width);

        for y in self.min.y..self.max.y {
            let relative_y = (y - chunk.section.min_y) as usize;
            let section_index = relative_y / CHUNK_WIDTH;
            let local_y = relative_y % CHUNK_WIDTH;

            let section = sections
                .get(section_index)
                .ok_or("Section outside chunk bounds")?;

            for z in start_z..end_z {
                let local_z = (z - origin_z) as usize;
                let row_start = self.index_of(start_x, y, z);

                let row = &mut self.states[row_start..row_start + (end_x - start_x) as usize];
                if let BlockPalette::Homogeneous(state) = section {
                    row.fill(state.as_u16());
                } else {
                    for (dst, x) in row.iter_mut().zip(start_x..end_x) {
                        *dst = section
                            .get((x - origin_x) as usize, local_y, local_z)
                            .as_u16();
                    }
                }
            }
        }

        Ok(())
    }

    /// Collects indices of live and pending block entities within this region.
    fn collect_block_entities(&mut self, world: &CoreWorld, chunk: &ChunkData) {
        let mut add_position = |pos: &InternalBlockPos| {
            if (self.min.x..self.max.x).contains(&pos.0.x)
                && (self.min.y..self.max.y).contains(&pos.0.y)
                && (self.min.z..self.max.z).contains(&pos.0.z)
            {
                let index = self.index_of(pos.0.x, pos.0.y, pos.0.z);
                self.block_entities.push(index as u32);
            }
        };

        // Match World::write_block_state_checked's lock order: sections, pending, live.
        let pending = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let live = world.block_entities.get(&chunk_pos);
        for pos in pending.keys() {
            add_position(pos);
        }
        if let Some(entities) = live {
            for pos in entities.keys() {
                add_position(pos);
            }
        }
    }
}

/// Reads a block region after validating its bounds and chunk availability.
pub(crate) fn read_region(
    world: &CoreWorld,
    min: BlockPos,
    max: BlockPos,
    expected_chunk: Option<&SyncChunk>,
) -> Result<BlockRegion, String> {
    if min.x >= max.x || min.y >= max.y || min.z >= max.z {
        return Err("min must be strictly less than max on every axis".to_string());
    }

    let min_internal = InternalBlockPos::from(min);
    let max_inclusive = InternalBlockPos::new(max.x - 1, max.y - 1, max.z - 1);
    if !(world.is_in_build_limit(min_internal) && world.is_in_build_limit(max_inclusive)) {
        return Err("All region coordinates must be within the world's build limits".to_string());
    }

    let dx = max.x.abs_diff(min.x);
    let dy = max.y.abs_diff(min.y);
    let dz = max.z.abs_diff(min.z);

    let vol = dx.saturating_mul(dy).saturating_mul(dz);
    if (vol as usize) > MAX_REGION_VOLUME {
        return Err(format!(
            "Region volume must be at most {MAX_REGION_VOLUME} blocks"
        ));
    }

    let first = min_internal.chunk_position();
    let last = max_inclusive.chunk_position();

    let chunks_x = first.x.abs_diff(last.x) + 1;
    let chunks_z = first.y.abs_diff(last.y) + 1;

    let chunk_count = chunks_x.saturating_mul(chunks_z) as usize;

    if chunk_count > MAX_REGION_CHUNKS {
        return Err(format!(
            "Region must intersect at most {MAX_REGION_CHUNKS} chunks"
        ));
    }

    let mut region = BlockRegion {
        min,
        max,
        states: vec![0; vol as usize],
        block_entities: Vec::new(),
    };

    for z in first.y..=last.y {
        for x in first.x..=last.x {
            let pos = Vector2::new(x, z);
            let chunk = world
                .level
                .loaded_chunks
                .get(&pos)
                .ok_or_else(|| format!("Chunk ({x}, {z}) is not loaded"))?;
            if expected_chunk.is_some_and(|expected| !Arc::ptr_eq(expected, chunk.value())) {
                return Err("Chunk unloaded".to_string());
            }

            chunk.section.with_blocks(|sections| {
                region.copy_chunk_states(&chunk, sections)?;
                region.collect_block_entities(world, &chunk);
                Ok::<_, String>(())
            })?;
        }
    }

    region.block_entities.sort_unstable();
    region.block_entities.dedup();

    Ok(region)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Block;

    #[test]
    fn clipped_rows_cross_chunk_and_section_boundaries() -> Result<(), String> {
        let mut region = BlockRegion {
            min: BlockPos {
                x: -1,
                y: -1,
                z: 15,
            },
            max: BlockPos { x: 2, y: 1, z: 17 },
            states: vec![u16::MAX; 12],
            block_entities: Vec::new(),
        };
        let stone = Block::STONE.default_state.id;
        let dirt = Block::DIRT.default_state.id;
        let air = Block::AIR.default_state.id.as_u16();
        for (x, z) in [(-1, 0), (0, 0), (-1, 1), (0, 1)] {
            let chunk = ChunkData::empty(x, z);
            if (x, z) == (-1, 0) {
                chunk.set_block_absolute_y(15, -1, 15, stone);
            } else if (x, z) == (0, 1) {
                chunk.set_block_absolute_y(1, 0, 0, dirt);
                chunk.set_block_absolute_y(0, -1, 0, stone);
            }
            chunk
                .section
                .with_blocks(|sections| region.copy_chunk_states(&chunk, sections))?;
        }

        let mut expected = [air; 12];
        expected[0] = stone.as_u16();
        expected[4] = stone.as_u16();
        expected[11] = dirt.as_u16();
        assert_eq!(region.states, expected);
        Ok(())
    }
}
