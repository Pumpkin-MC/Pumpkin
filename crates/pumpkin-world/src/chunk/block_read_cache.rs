//! Recently read blocks of each thread, so repeated reads skip the lock of the chunk.

use super::palette::BlockPalette;
use pumpkin_data::BlockStateId;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

/// Both must be powers of two.
const CHUNK_SLOTS: usize = 16;
const BLOCK_SLOTS: usize = 1024;

/// Counts the block changes of one chunk. Only bump it while holding the block write lock.
pub struct BlockRevision {
    /// Never reused, unlike the address of a chunk.
    chunk_id: u64,
    changes: AtomicU64,
}

impl Default for BlockRevision {
    fn default() -> Self {
        static NEXT_CHUNK_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            chunk_id: NEXT_CHUNK_ID.fetch_add(1, Ordering::Relaxed),
            changes: AtomicU64::new(0),
        }
    }
}

impl BlockRevision {
    pub fn get(&self) -> u64 {
        self.changes.load(Ordering::Acquire)
    }

    /// Records changes at unnamed positions, which drops all cached blocks of the chunk.
    pub fn bump(&self) {
        self.changes.fetch_add(1, Ordering::Release);
    }

    /// Records a change of one block. The other blocks this thread has cached stay valid.
    pub fn bump_block(&self, position: BlockIndex, state: BlockStateId) {
        let previous = self.changes.fetch_add(1, Ordering::Release);
        CACHE.with(|cache| cache.replace_block(self.chunk_id, previous, position, state));
    }

    /// The block at `position` if this thread read it and the chunk has not changed since.
    #[inline]
    pub fn cached_block(&self, position: BlockIndex) -> Option<BlockStateId> {
        CACHE.with(|cache| cache.get(self.chunk_id, self.get(), position))
    }

    /// Caches a block. Only call it while holding the block read lock `state` was read under.
    pub fn cache_block(&self, position: BlockIndex, state: BlockStateId) {
        CACHE.with(|cache| cache.insert(self.chunk_id, self.get(), position, state));
    }
}

/// Position of a block within its chunk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BlockIndex(u32);

impl BlockIndex {
    #[inline]
    pub const fn new(relative_x: usize, relative_y: usize, relative_z: usize) -> Self {
        Self(
            ((relative_y * BlockPalette::SIZE + relative_z) * BlockPalette::SIZE + relative_x)
                as u32,
        )
    }

    const fn slot(self) -> usize {
        self.0 as usize % BLOCK_SLOTS
    }
}

#[derive(Clone, Copy)]
struct ChunkSlot {
    chunk_id: u64,
    revision: u64,
    /// Marks the blocks cached for this chunk and revision.
    stamp: u64,
}

#[derive(Clone, Copy)]
struct BlockSlot {
    stamp: u64,
    position: BlockIndex,
    state: BlockStateId,
}

// Four entries per cache line.
const _: () = assert!(size_of::<BlockSlot>() == 16);

struct BlockReadCache {
    chunks: [Cell<ChunkSlot>; CHUNK_SLOTS],
    blocks: [Cell<BlockSlot>; BLOCK_SLOTS],
    /// Stamp 0 is never handed out, so empty slots match nothing.
    last_stamp: Cell<u64>,
}

thread_local! {
    static CACHE: BlockReadCache = const { BlockReadCache::new() };
}

impl BlockReadCache {
    const fn new() -> Self {
        Self {
            chunks: [const {
                Cell::new(ChunkSlot {
                    chunk_id: 0,
                    revision: 0,
                    stamp: 0,
                })
            }; CHUNK_SLOTS],
            blocks: [const {
                Cell::new(BlockSlot {
                    stamp: 0,
                    position: BlockIndex(0),
                    state: BlockStateId::AIR,
                })
            }; BLOCK_SLOTS],
            last_stamp: Cell::new(0),
        }
    }

    const fn chunk(&self, chunk_id: u64) -> &Cell<ChunkSlot> {
        &self.chunks[chunk_id as usize % CHUNK_SLOTS]
    }

    #[inline]
    fn get(&self, chunk_id: u64, revision: u64, position: BlockIndex) -> Option<BlockStateId> {
        let chunk = self.chunk(chunk_id).get();
        let block = self.blocks[position.slot()].get();
        (chunk.chunk_id == chunk_id
            && chunk.revision == revision
            && block.stamp == chunk.stamp
            && block.position == position)
            .then_some(block.state)
    }

    fn insert(&self, chunk_id: u64, revision: u64, position: BlockIndex, state: BlockStateId) {
        let slot = self.chunk(chunk_id);
        let mut chunk = slot.get();
        if chunk.chunk_id != chunk_id || chunk.revision != revision {
            let stamp = self.last_stamp.get() + 1;
            self.last_stamp.set(stamp);
            chunk = ChunkSlot {
                chunk_id,
                revision,
                stamp,
            };
            slot.set(chunk);
        }
        self.store(chunk.stamp, position, state);
    }

    fn store(&self, stamp: u64, position: BlockIndex, state: BlockStateId) {
        self.blocks[position.slot()].set(BlockSlot {
            stamp,
            position,
            state,
        });
    }

    /// Moves the cached blocks on to the next revision if they were up to date before it.
    fn replace_block(
        &self,
        chunk_id: u64,
        previous: u64,
        position: BlockIndex,
        state: BlockStateId,
    ) {
        let slot = self.chunk(chunk_id);
        let chunk = slot.get();
        if chunk.chunk_id == chunk_id && chunk.revision == previous {
            slot.set(ChunkSlot {
                revision: previous.wrapping_add(1),
                ..chunk
            });
            self.store(chunk.stamp, position, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CHUNK_SLOTS;
    use crate::chunk::ChunkSections;
    use pumpkin_data::{Block, BlockStateId};

    const STONE: BlockStateId = Block::STONE.default_state.id;
    const DIRT: BlockStateId = Block::DIRT.default_state.id;

    fn cached(sections: &ChunkSections, y: usize) -> Option<BlockStateId> {
        sections
            .block_revision
            .cached_block(super::BlockIndex::new(1, y, 2))
    }

    #[test]
    fn own_changes_keep_the_other_cached_blocks() {
        let sections = ChunkSections::new(2, 0);
        assert_eq!(
            sections.get_block_absolute_y(1, 3, 2),
            Some(BlockStateId::AIR)
        );
        assert_eq!(
            sections.get_block_absolute_y(1, 4, 2),
            Some(BlockStateId::AIR)
        );

        sections.set_relative_block(1, 3, 2, STONE);
        assert_eq!(cached(&sections, 3), Some(STONE));
        assert_eq!(cached(&sections, 4), Some(BlockStateId::AIR));
    }

    #[test]
    fn changes_of_another_thread_are_seen() {
        let sections = ChunkSections::new(2, 0);
        assert_eq!(
            sections.get_block_absolute_y(1, 3, 2),
            Some(BlockStateId::AIR)
        );
        std::thread::scope(|scope| {
            scope.spawn(|| sections.set_relative_block(1, 3, 2, STONE));
        });
        assert_eq!(cached(&sections, 3), None);
        // An own change must not bring back what was cached before the foreign one.
        sections.set_relative_block(1, 4, 2, DIRT);
        assert_eq!(cached(&sections, 3), None);
        assert_eq!(sections.get_block_absolute_y(1, 3, 2), Some(STONE));
        assert_eq!(sections.get_block_absolute_y(1, 4, 2), Some(DIRT));
    }

    #[test]
    fn blocks_sharing_a_slot_are_told_apart() {
        // Positions whose heights differ by a multiple of 4 share a slot.
        let sections = ChunkSections::new(20, 0);
        sections.set_relative_block(1, 3, 2, STONE);
        sections.set_relative_block(1, 259, 2, DIRT);
        for _ in 0..2 {
            assert_eq!(sections.get_block_absolute_y(1, 3, 2), Some(STONE));
            assert_eq!(sections.get_block_absolute_y(1, 259, 2), Some(DIRT));
        }
    }

    #[test]
    fn chunks_sharing_a_slot_are_told_apart() {
        // Other tests create chunks too, so search for the partner instead of counting.
        let first = ChunkSections::new(1, 0);
        let slot = |chunk: &ChunkSections| chunk.block_revision.chunk_id as usize % CHUNK_SLOTS;
        let second = std::iter::repeat_with(|| ChunkSections::new(1, 0))
            .find(|chunk| slot(chunk) == slot(&first))
            .unwrap();
        first.set_relative_block(1, 3, 2, STONE);
        second.set_relative_block(1, 3, 2, DIRT);
        assert_eq!(first.block_revision(), second.block_revision());

        // Nothing is read in between, so only the chunk id tells the cached block apart.
        for _ in 0..2 {
            assert_eq!(first.get_block_absolute_y(1, 3, 2), Some(STONE));
            assert_eq!(second.get_block_absolute_y(1, 3, 2), Some(DIRT));
        }
    }

    #[test]
    fn heights_outside_the_chunk_are_not_cached() {
        let sections = ChunkSections::new(1, 0);
        sections.set_relative_block(1, 0, 2, STONE);
        assert_eq!(sections.get_block_absolute_y(1, 0, 2), Some(STONE));
        for _ in 0..2 {
            assert_eq!(sections.get_block_absolute_y(1, 16, 2), None);
            assert_eq!(sections.get_block_absolute_y(1, -1, 2), None);
            // Its index would wrap around to the one of height 0.
            assert_eq!(sections.get_block_absolute_y(1, 1 << 24, 2), None);
        }
    }
}
