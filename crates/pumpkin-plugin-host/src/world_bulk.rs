use crate::{common::BlockPos, world_blocks::BlockFlags};
use pumpkin_core::world::World as CoreWorld;
use pumpkin_data::BlockStateId;
use pumpkin_macros::api;
use pumpkin_util::math::{position::BlockPos as InternalBlockPos, vector2::Vector2};
use pumpkin_world::{
    chunk::{CHUNK_WIDTH, ChunkData, palette::BlockPalette},
    level::SyncChunk,
};
use std::{collections::HashSet, sync::Arc};

pub const API_INTERFACE: &str = "world";

const MAX_DIFF_CHANGES: usize = 65_536;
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

/// A state replacement guarded by the state observed at capture time.
#[api(since = "0.3.0")]
#[derive(Clone, Copy)]
pub struct ConditionalBlockChange {
    pub index: u32,
    pub expected: u16,
    pub state: u16,
}

/// Sparse conditional writes using the bounds and index order of a block region.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct ConditionalBlockDiff {
    pub min: BlockPos,
    pub max: BlockPos,
    pub changes: Vec<ConditionalBlockChange>,
}

/// Each requested index is counted once or listed in one of the two failure lists.
#[api(since = "0.3.0")]
#[derive(Clone, Default)]
pub struct BlockBatchResult {
    pub changed: u32,
    pub unchanged: u32,
    /// Region indices whose current state differed from the expected state.
    pub conflicts: Vec<u32>,
    /// Region indices whose chunks were unavailable at write time.
    pub unavailable: Vec<u32>,
}

/// Unnamed Java NBT for one block entity at a region-relative index.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct BlockEntityNbt {
    pub index: u32,
    pub nbt: Vec<u8>,
}

pub(crate) struct RegionBounds {
    min: BlockPos,
    width: u32,
    depth: u32,
    volume: u32,
    first: Vector2<i32>,
    last: Vector2<i32>,
}

impl RegionBounds {
    pub(crate) fn new(world: &CoreWorld, min: BlockPos, max: BlockPos) -> Result<Self, String> {
        if min.x >= max.x || min.y >= max.y || min.z >= max.z {
            return Err("min must be strictly less than max on every axis".to_string());
        }

        let min_internal = InternalBlockPos::from(min);
        let max_inclusive = InternalBlockPos::new(max.x - 1, max.y - 1, max.z - 1);
        if !(world.is_in_build_limit(min_internal) && world.is_in_build_limit(max_inclusive)) {
            return Err(
                "All region coordinates must be within the world's build limits".to_string(),
            );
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

        Ok(Self {
            min,
            width: dx,
            depth: dz,
            volume: vol,
            first,
            last,
        })
    }

    const fn position(&self, index: u32) -> InternalBlockPos {
        let row = index / self.width;
        InternalBlockPos::new(
            self.min.x + (index % self.width) as i32,
            self.min.y + (row / self.depth) as i32,
            self.min.z + (row % self.depth) as i32,
        )
    }

    pub(crate) fn positions(
        &self,
        indices: impl ExactSizeIterator<Item = u32>,
    ) -> Result<Vec<InternalBlockPos>, String> {
        if indices.len() > MAX_DIFF_CHANGES {
            return Err(format!("Batch exceeds {MAX_DIFF_CHANGES} entries"));
        }
        let mut seen = HashSet::with_capacity(indices.len());
        indices
            .map(|index| {
                if index >= self.volume || !seen.insert(index) {
                    return Err(format!("Invalid or duplicate region index {index}"));
                }
                Ok(self.position(index))
            })
            .collect()
    }
}

pub(crate) fn state_id(id: u16) -> Result<BlockStateId, String> {
    BlockStateId::new(id).ok_or_else(|| format!("Invalid block state ID {id}"))
}

impl BlockBatchResult {
    fn write(
        &mut self,
        world: &Arc<CoreWorld>,
        flags: pumpkin_world::world::BlockFlags,
        index: u32,
        pos: InternalBlockPos,
        state: BlockStateId,
        expected: Option<BlockStateId>,
    ) {
        let mismatch = std::cell::Cell::new(false);
        let previous = world.set_block_state_if(&pos, state, flags, |current| {
            let matches = expected.is_none_or(|id| current == id);
            mismatch.set(!matches);
            matches
        });
        match previous {
            Some(old) if old == state => self.unchanged += 1,
            Some(_) => self.changed += 1,
            None if mismatch.get() => self.conflicts.push(index),
            None => self.unavailable.push(index),
        }
    }
}

impl BlockDiff {
    pub(crate) fn apply(
        self,
        world: &Arc<CoreWorld>,
        flags: BlockFlags,
    ) -> Result<BlockBatchResult, String> {
        let bounds = RegionBounds::new(world, self.min, self.max)?;
        let positions = bounds.positions(self.changes.iter().map(|c| c.index))?;
        let states = self
            .changes
            .iter()
            .map(|c| state_id(c.state))
            .collect::<Result<Vec<_>, _>>()?;
        let mut result = BlockBatchResult::default();
        let flags = flags.into();
        for ((change, pos), state) in self.changes.into_iter().zip(positions).zip(states) {
            result.write(world, flags, change.index, pos, state, None);
        }
        Ok(result)
    }
}

impl ConditionalBlockDiff {
    pub(crate) fn apply(
        self,
        world: &Arc<CoreWorld>,
        flags: BlockFlags,
    ) -> Result<BlockBatchResult, String> {
        let bounds = RegionBounds::new(world, self.min, self.max)?;
        let positions = bounds.positions(self.changes.iter().map(|c| c.index))?;
        let states = self
            .changes
            .iter()
            .map(|change| Ok((state_id(change.expected)?, state_id(change.state)?)))
            .collect::<Result<Vec<_>, String>>()?;
        let mut result = BlockBatchResult::default();
        let flags = flags.into();
        for ((change, pos), (expected, state)) in
            self.changes.into_iter().zip(positions).zip(states)
        {
            result.write(world, flags, change.index, pos, state, Some(expected));
        }
        Ok(result)
    }
}

const MAX_PLUGIN_TICKETS: usize = 64;

#[derive(Default)]
pub struct ChunkTickets {
    held: std::sync::Mutex<Vec<ChunkTicket>>,
}

struct ChunkTicket {
    world: std::sync::Weak<CoreWorld>,
    pos: Vector2<i32>,
}

impl Drop for ChunkTicket {
    fn drop(&mut self) {
        if let Some(world) = self.world.upgrade()
            && world.level.release_chunk_ticket(self.pos)
        {
            world.update_active_chunks();
        }
    }
}

impl ChunkTickets {
    pub(crate) fn add(&self, world: &Arc<CoreWorld>, pos: Vector2<i32>) -> Result<bool, String> {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.retain(|ticket| ticket.world.strong_count() > 0);
        let owner = Arc::downgrade(world);
        if held
            .iter()
            .any(|ticket| ticket.world.ptr_eq(&owner) && ticket.pos == pos)
        {
            return Ok(false);
        }
        if held.len() >= MAX_PLUGIN_TICKETS {
            return Err(format!(
                "Plugin ticket limit of {MAX_PLUGIN_TICKETS} reached"
            ));
        }
        let activated = world
            .level
            .acquire_chunk_ticket(pos, true)
            .ok_or("Chunk is not loaded")?;
        held.push(ChunkTicket { world: owner, pos });
        drop(held);
        if activated {
            world.update_active_chunks();
        }
        Ok(true)
    }

    pub(crate) fn remove(&self, world: &Arc<CoreWorld>, pos: Vector2<i32>) -> bool {
        let removed = {
            let mut held = self
                .held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let owner = Arc::downgrade(world);
            let Some(index) = held
                .iter()
                .position(|ticket| ticket.world.ptr_eq(&owner) && ticket.pos == pos)
            else {
                return false;
            };
            held.swap_remove(index)
        };
        drop(removed);
        true
    }
}

impl BlockRegion {
    pub(crate) fn paste(
        self,
        world: &Arc<CoreWorld>,
        destination_min: BlockPos,
        flags: BlockFlags,
    ) -> Result<BlockBatchResult, String> {
        let translate = |min: i32, max: i32, dest: i32| {
            max.checked_sub(min)
                .and_then(|size| dest.checked_add(size))
                .ok_or("Region coordinate overflow")
        };
        let destination_max = BlockPos {
            x: translate(self.min.x, self.max.x, destination_min.x)?,
            y: translate(self.min.y, self.max.y, destination_min.y)?,
            z: translate(self.min.z, self.max.z, destination_min.z)?,
        };
        let bounds = RegionBounds::new(world, destination_min, destination_max)?;
        if self.states.len() != bounds.volume as usize {
            return Err("State count must equal the region volume".to_string());
        }
        if self
            .block_entities
            .last()
            .is_some_and(|&i| i >= bounds.volume)
            || self
                .block_entities
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
        {
            return Err(
                "Block entity indices must be in bounds and strictly increasing".to_string(),
            );
        }
        let states = self
            .states
            .into_iter()
            .map(state_id)
            .collect::<Result<Vec<_>, _>>()?;
        let mut result = BlockBatchResult::default();
        let flags = flags.into();
        for (index, state) in (0..bounds.volume).zip(states) {
            result.write(world, flags, index, bounds.position(index), state, None);
        }
        Ok(result)
    }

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
    let bounds = RegionBounds::new(world, min, max)?;
    let RegionBounds { first, last, .. } = bounds;
    let mut region = BlockRegion {
        min,
        max,
        states: vec![0; bounds.volume as usize],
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
    fn sparse_indices_preserve_input_order_and_reject_invalid_batches() -> Result<(), String> {
        let bounds = RegionBounds {
            min: BlockPos {
                x: -1,
                y: -1,
                z: 15,
            },
            width: 3,
            depth: 2,
            volume: 12,
            first: Vector2::new(-1, 0),
            last: Vector2::new(0, 1),
        };
        assert_eq!(
            bounds.positions([10, 2, 6].into_iter())?,
            [
                InternalBlockPos::new(0, 0, 16),
                InternalBlockPos::new(1, -1, 15),
                InternalBlockPos::new(-1, 0, 15),
            ]
        );
        assert!(bounds.positions([2, 10, 2].into_iter()).is_err());
        assert!(bounds.positions([0, 12].into_iter()).is_err());
        Ok(())
    }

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
