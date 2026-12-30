//! Change tracking of block entities, queued for the world's flush after the block entity tick.
//!
//! Vanilla `BlockEntity.setChanged` marks the chunk unsaved and calls
//! `Level.updateNeighbourForOutputSignal` right away. Pumpkin ticks block entities in parallel,
//! so it defers both until after the tick. A change queues its entity's position once, so the
//! flush visits only the entities that changed instead of every block entity in the world.

mod lock;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crossbeam::queue::SegQueue;
use dashmap::DashMap;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::region::cell_at;
use rustc_hash::FxBuildHasher;

use lock::Lock;

/// Positions of block entities that changed since the flush last saw them.
type ChangeQueue = SegQueue<BlockPos>;

/// One [`ChangeQueue`] per region cell. Cells never move between queues when regions merge or
/// split, so a region finds all its changes, and only those, in the cells it owns.
#[derive(Default)]
pub struct ChangeQueues(DashMap<Vector2<i32>, Arc<ChangeQueue>, FxBuildHasher>);

impl ChangeQueues {
    /// Connects the entity to the queue of its cell.
    pub(crate) fn attach(&self, changes: &BlockEntityChanges, pos: BlockPos) {
        // The guard keeps `remove_unused` away until the entity holds the queue.
        let queue = self.0.entry(cell_at(pos.chunk_position())).or_default();
        changes.attach(&queue, pos);
    }

    /// Takes the queued positions of these cells.
    pub(crate) fn drain(&self, cells: &[Vector2<i32>]) -> Vec<BlockPos> {
        let mut positions = Vec::new();
        for cell in cells {
            if let Some(queue) = self.0.get(cell) {
                positions.extend(std::iter::from_fn(|| queue.pop()));
            }
        }
        positions
    }

    /// Takes the queued positions of the whole world.
    pub(crate) fn drain_all(&self) -> Vec<BlockPos> {
        let mut positions = Vec::new();
        for queue in &self.0 {
            positions.extend(std::iter::from_fn(|| queue.pop()));
        }
        positions
    }

    /// Drops the queue of the chunk's cell if no block entity is attached to it any more.
    pub(crate) fn remove_unused(&self, chunk: Vector2<i32>) {
        self.0
            .remove_if(&cell_at(chunk), |_, queue| Arc::strong_count(queue) == 1);
    }
}

/// The NBT differs from the last save.
const UNSAVED: u8 = 1;
/// The comparator output may have changed.
const COMPARATOR: u8 = 1 << 1;
/// The position is in the queue, or the change waits for [`BlockEntityChanges::attach`].
const QUEUED: u8 = 1 << 2;

/// What the flush has to do for one block entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingChanges {
    pub unsaved: bool,
    pub comparator: bool,
}

/// The change flags of one block entity, with one queue entry for all of them.
pub struct BlockEntityChanges {
    bits: AtomicU8,
    /// The cell's queue and the packed position (vanilla `BlockPos.asLong`), packed to keep
    /// this at 32 bytes per block entity. Locked only by [`Self::attach`] and when a change
    /// queues the entity.
    queue: Lock<Option<(Arc<ChangeQueue>, i64)>>,
}

impl Default for BlockEntityChanges {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockEntityChanges {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bits: AtomicU8::new(0),
            queue: Lock::new(None),
        }
    }

    /// Starts unsaved, for an entity that has to be written once it is in a world.
    #[must_use]
    pub const fn new_unsaved() -> Self {
        Self {
            bits: AtomicU8::new(UNSAVED),
            queue: Lock::new(None),
        }
    }

    fn mark(&self, bits: u8) {
        let previous = self.bits.fetch_or(bits | QUEUED, Ordering::AcqRel);
        if previous & QUEUED == 0
            && let Some((queue, pos)) = &*self.queue.lock()
        {
            queue.push(BlockPos::from_i64(*pos));
        }
    }

    /// The NBT changed: save it with the chunk.
    pub fn mark_unsaved(&self) {
        self.mark(UNSAVED);
    }

    /// The comparator output may have changed: update the neighbours.
    pub fn mark_comparator(&self) {
        self.mark(COMPARATOR);
    }

    /// Both, like a vanilla `setChanged` after an inventory change.
    pub fn mark_changed(&self) {
        self.mark(UNSAVED | COMPARATOR);
    }

    #[must_use]
    pub fn is_unsaved(&self) -> bool {
        self.bits.load(Ordering::Acquire) & UNSAVED != 0
    }

    #[must_use]
    pub fn is_comparator(&self) -> bool {
        self.bits.load(Ordering::Acquire) & COMPARATOR != 0
    }

    /// Clears the unsaved flag. A queued position stays queued; the flush skips it.
    pub fn clear_unsaved(&self) {
        self.bits.fetch_and(!UNSAVED, Ordering::AcqRel);
    }

    pub fn clear_comparator(&self) {
        self.bits.fetch_and(!COMPARATOR, Ordering::AcqRel);
    }

    /// Copies a comparator flag, for an entity that replaces another.
    pub fn assign_comparator(&self, set: bool) {
        if set {
            self.mark_comparator();
        } else {
            self.clear_comparator();
        }
    }

    /// Connects the entity to a queue and queues it if it changed before. Replaces the queue of
    /// a previous world, like vanilla `BlockEntity.setLevel`.
    fn attach(&self, queue: &Arc<ChangeQueue>, pos: BlockPos) {
        *self.queue.lock() = Some((queue.clone(), pos.as_long()));
        // A set flag may stand for an entry in the previous queue, so queue again below.
        let previous = self.bits.fetch_and(!QUEUED, Ordering::AcqRel);
        if previous & (UNSAVED | COMPARATOR) != 0 {
            self.mark(0);
        }
    }

    /// For the flush: ends the queued state and clears the comparator flag in one step. The
    /// unsaved flag stays until the save clears it. A change after this queues the entity again.
    pub(crate) fn take_pending(&self) -> PendingChanges {
        let previous = self
            .bits
            .fetch_and(!(QUEUED | COMPARATOR), Ordering::AcqRel);
        PendingChanges {
            unsaved: previous & UNSAVED != 0,
            comparator: previous & COMPARATOR != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(queue: &ChangeQueue) -> Vec<BlockPos> {
        std::iter::from_fn(|| queue.pop()).collect()
    }

    #[test]
    fn a_change_queues_once_until_the_flush_sees_it() {
        let queue = Arc::new(ChangeQueue::new());
        let pos = BlockPos::new(1, 2, 3);
        let changes = BlockEntityChanges::new();
        changes.attach(&queue, pos);
        assert!(drain(&queue).is_empty());

        changes.mark_unsaved();
        changes.mark_comparator();
        changes.mark_changed();
        assert_eq!(drain(&queue), [pos]);
        assert_eq!(
            changes.take_pending(),
            PendingChanges {
                unsaved: true,
                comparator: true
            }
        );
        assert!(changes.is_unsaved(), "the save clears the unsaved flag");
        assert!(!changes.is_comparator());

        changes.mark_comparator();
        assert_eq!(
            drain(&queue),
            [pos],
            "a change after the flush queues again"
        );
    }

    #[test]
    fn changes_before_attach_are_queued_by_attach() {
        let queue = Arc::new(ChangeQueue::new());
        let pos = BlockPos::new(-4, 70, 9);
        let changes = BlockEntityChanges::new();
        changes.mark_changed();
        assert!(drain(&queue).is_empty());
        changes.attach(&queue, pos);
        assert_eq!(drain(&queue), [pos]);

        let loaded = BlockEntityChanges::new_unsaved();
        loaded.attach(&queue, pos);
        assert_eq!(drain(&queue), [pos]);

        let clean = BlockEntityChanges::new();
        clean.attach(&queue, pos);
        assert!(drain(&queue).is_empty());
    }

    #[test]
    fn attaching_to_another_world_moves_the_queue() {
        let (first, second) = (Arc::new(ChangeQueue::new()), Arc::new(ChangeQueue::new()));
        let pos = BlockPos::new(1, 2, 3);
        let changes = BlockEntityChanges::new();
        changes.attach(&first, pos);
        // Still queued in the first world when it moves.
        changes.mark_changed();
        changes.attach(&second, pos);
        assert_eq!(drain(&first), [pos]);
        assert_eq!(drain(&second), [pos]);
        assert!(changes.take_pending().comparator);

        changes.mark_comparator();
        assert!(drain(&first).is_empty());
        assert_eq!(drain(&second), [pos]);
    }

    #[test]
    fn clearing_does_not_queue() {
        let queue = Arc::new(ChangeQueue::new());
        let changes = BlockEntityChanges::new();
        changes.attach(&queue, BlockPos::new(0, 0, 0));
        changes.clear_unsaved();
        changes.assign_comparator(false);
        assert!(drain(&queue).is_empty());
    }

    /// Whichever of a change and [`BlockEntityChanges::attach`] comes last has to queue it.
    #[test]
    fn a_change_during_attach_is_not_lost() {
        const ROUNDS: usize = if cfg!(miri) { 20 } else { 2_000 };
        let pos = BlockPos::new(1, 2, 3);
        for _ in 0..ROUNDS {
            let (first, second) = (Arc::new(ChangeQueue::new()), Arc::new(ChangeQueue::new()));
            let changes = BlockEntityChanges::new();
            changes.attach(&first, pos);
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    changes.mark_comparator();
                });
                start.wait();
                changes.attach(&second, pos);
            });
            assert!(drain(&second).contains(&pos));
            assert!(changes.take_pending().comparator);
        }
    }

    #[test]
    fn a_drain_leaves_the_changes_of_other_cells() {
        let queues = ChangeQueues::default();
        // Chunk -1 is in cell -1, chunks 0 and 31 in cell 0, chunk 32 in cell 1.
        let positions = [-1, 0, 511, 512].map(|x| BlockPos::new(x, 64, 0));
        let changes = positions.map(|pos| {
            let changes = BlockEntityChanges::new_unsaved();
            queues.attach(&changes, pos);
            changes
        });
        let mut own = queues.drain(&[Vector2::new(0, 0)]);
        own.sort_unstable_by_key(|pos| pos.0.x);
        assert_eq!(own, positions[1..3]);
        assert_eq!(queues.drain(&[Vector2::new(1, 0)]), [positions[3]]);
        assert_eq!(queues.drain_all(), [positions[0]]);
        assert!(changes.iter().all(BlockEntityChanges::is_unsaved));
    }

    #[test]
    fn a_queue_stays_while_an_entity_is_attached() {
        let queues = ChangeQueues::default();
        let pos = BlockPos::new(1, 2, 3);
        let changes = BlockEntityChanges::new();
        queues.attach(&changes, pos);
        queues.remove_unused(pos.chunk_position());
        changes.mark_unsaved();
        assert_eq!(queues.drain_all(), [pos]);

        drop(changes);
        queues.remove_unused(pos.chunk_position());
        assert!(queues.0.is_empty());
    }

    #[test]
    fn stays_small() {
        assert!(size_of::<BlockEntityChanges>() <= 32);
    }

    #[test]
    fn queues_the_attached_position() {
        let queue = Arc::new(ChangeQueue::new());
        let changes = BlockEntityChanges::new();
        let pos = BlockPos::new(-29_999_984, -64, 29_999_984);
        changes.attach(&queue, pos);
        changes.mark_unsaved();
        assert_eq!(drain(&queue), [pos]);
    }
}
