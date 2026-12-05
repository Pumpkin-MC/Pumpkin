//! The moving blocks of a world: creation order for ticking, positions for collisions.
//!
//! Vanilla ticks block entities one after another in the order they were created, and a moving
//! block's entity pushes depend on that order. Its collision shape also reaches into the
//! neighbouring cell, which vanilla finds through `hasLargeCollisionShape`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashMap;

use crate::block::entities::BlockEntity;
use crate::block::entities::piston::PistonBlockEntity;
use crate::world::World;

/// Restored from a save: created before everything this run, order unknown.
const RESTORED: u64 = 0;

#[derive(Default)]
pub struct MovingBlocks {
    next_order: AtomicU64,
    /// Position to creation order.
    order: RwLock<FxHashMap<BlockPos, u64>>,
    /// `order.len()`, so collision queries skip the lock while nothing moves.
    len: AtomicUsize,
}

impl MovingBlocks {
    #[must_use]
    pub fn is_moving_block(block_entity: &dyn BlockEntity) -> bool {
        block_entity.as_any().is::<PistonBlockEntity>()
    }

    /// A piston created a moving block.
    pub fn track(&self, pos: BlockPos) {
        let created = self.next_order.fetch_add(1, Ordering::Relaxed) + 1;
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        order.insert(pos, created);
        self.len.store(order.len(), Ordering::Relaxed);
    }

    /// A moving block came back from a save.
    pub fn track_restored(&self, pos: BlockPos) {
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        order.entry(pos).or_insert(RESTORED);
        self.len.store(order.len(), Ordering::Relaxed);
    }

    pub fn untrack(&self, pos: &BlockPos) {
        if self.len.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        order.remove(pos);
        self.len.store(order.len(), Ordering::Relaxed);
    }

    /// Moving blocks whose shape can reach into `area`: their cell is at most one block away.
    #[must_use]
    pub fn near(&self, area: &BoundingBox) -> Vec<BlockPos> {
        if self.len.load(Ordering::Relaxed) == 0 {
            return Vec::new();
        }
        let order = self
            .order
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let min = area.min_block_pos().0;
        let max = area.max_block_pos().0;
        order
            .keys()
            .filter(|pos| {
                let pos = pos.0;
                (min.x - 1..=max.x + 1).contains(&pos.x)
                    && (min.y - 1..=max.y + 1).contains(&pos.y)
                    && (min.z - 1..=max.z + 1).contains(&pos.z)
            })
            .copied()
            .collect()
    }

    /// Ticks `moving` one after another in creation order, ties by position.
    pub fn tick(&self, world: &Arc<World>, mut moving: Vec<Arc<dyn BlockEntity>>) {
        if self.len.load(Ordering::Relaxed) == 0 && moving.is_empty() {
            return;
        }
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Unloaded chunks drop their block entities without removing them.
        order.retain(|pos, _| world.get_live_block_entity(pos).is_some());
        self.len.store(order.len(), Ordering::Relaxed);
        moving.sort_by_key(|block_entity| {
            let pos = block_entity.get_position();
            let created = order.get(&pos).copied().unwrap_or(RESTORED);
            (created, pos.0.y, pos.0.z, pos.0.x)
        });
        // Ticking removes finished moving blocks, which takes the lock again.
        drop(order);
        for block_entity in moving {
            block_entity.tick(world);
        }
    }
}
