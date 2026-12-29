//! The moving blocks of a world: creation order for ticking, positions for collisions.
//!
//! Vanilla ticks block entities one after another in the order they were created, and a moving
//! block's entity pushes depend on that order. Its collision shape also reaches into the
//! neighbouring cell, which vanilla finds through `hasLargeCollisionShape`.

use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use dashmap::DashMap;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxBuildHasher, FxHashMap};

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
    /// The positions in `order` by chunk, so collision queries only read the chunks they touch
    /// and never take the `order` lock. Changed only while holding the `order` write lock.
    by_chunk: DashMap<Vector2<i32>, Vec<BlockPos>, FxBuildHasher>,
    /// `order.len()`, so collision queries return early while nothing moves.
    len: AtomicUsize,
}

impl MovingBlocks {
    #[must_use]
    pub fn is_moving_block(block_entity: &dyn BlockEntity) -> bool {
        block_entity.as_any().is::<PistonBlockEntity>()
    }

    /// Whether no moving block is tracked. Every live moving block is tracked, so the tick can
    /// skip sorting them out while this holds.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len.load(Ordering::Relaxed) == 0
    }

    /// A piston created a moving block.
    pub fn track(&self, pos: BlockPos) {
        let created = self.next_order.fetch_add(1, Ordering::Relaxed) + 1;
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if order.insert(pos, created).is_none() {
            self.index(pos);
        }
        self.len.store(order.len(), Ordering::Relaxed);
    }

    /// A moving block came back from a save.
    pub fn track_restored(&self, pos: BlockPos) {
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Entry::Vacant(entry) = order.entry(pos) {
            entry.insert(RESTORED);
            self.index(pos);
        }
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
        if order.remove(pos).is_some() {
            self.unindex(pos);
        }
        self.len.store(order.len(), Ordering::Relaxed);
    }

    fn index(&self, pos: BlockPos) {
        self.by_chunk
            .entry(pos.chunk_position())
            .or_default()
            .push(pos);
    }

    fn unindex(&self, pos: &BlockPos) {
        let chunk = pos.chunk_position();
        if let Some(mut positions) = self.by_chunk.get_mut(&chunk)
            && let Some(index) = positions.iter().position(|tracked| tracked == pos)
        {
            positions.swap_remove(index);
        }
        self.by_chunk
            .remove_if(&chunk, |_, positions| positions.is_empty());
    }

    /// Positions of the moving blocks in the chunks that pass `in_chunk`.
    #[must_use]
    pub fn in_chunks(&self, in_chunk: impl Fn(Vector2<i32>) -> bool) -> Vec<BlockPos> {
        if self.is_empty() {
            return Vec::new();
        }
        self.by_chunk
            .iter()
            .filter(|chunk| in_chunk(*chunk.key()))
            .flat_map(|chunk| chunk.value().clone())
            .collect()
    }

    /// Moving blocks whose shape can reach into `area`: their cell is at most one block away.
    #[must_use]
    pub fn near(&self, area: &BoundingBox) -> Vec<BlockPos> {
        if self.is_empty() {
            return Vec::new();
        }
        let (min, max) = (area.min_block_pos().0, area.max_block_pos().0);
        let min = BlockPos::new(
            min.x.saturating_sub(1),
            min.y.saturating_sub(1),
            min.z.saturating_sub(1),
        );
        let max = BlockPos::new(
            max.x.saturating_add(1),
            max.y.saturating_add(1),
            max.z.saturating_add(1),
        );
        let in_reach = |pos: &&BlockPos| {
            (min.0.x..=max.0.x).contains(&pos.0.x)
                && (min.0.y..=max.0.y).contains(&pos.0.y)
                && (min.0.z..=max.0.z).contains(&pos.0.z)
        };
        let min_chunk = min.chunk_position();
        let max_chunk = max.chunk_position();
        let chunk_count = (i64::from(max_chunk.x) - i64::from(min_chunk.x) + 1)
            * (i64::from(max_chunk.y) - i64::from(min_chunk.y) + 1);

        let mut found = Vec::new();
        // A huge box covers more chunks than hold moving blocks, so walk those instead.
        if chunk_count > self.by_chunk.len() as i64 {
            for positions in &self.by_chunk {
                found.extend(positions.iter().filter(in_reach));
            }
        } else {
            for chunk_x in min_chunk.x..=max_chunk.x {
                for chunk_z in min_chunk.y..=max_chunk.y {
                    if let Some(positions) = self.by_chunk.get(&Vector2::new(chunk_x, chunk_z)) {
                        found.extend(positions.iter().filter(in_reach));
                    }
                }
            }
        }
        found
    }

    /// Ticks `moving` one after another in creation order, ties by position.
    pub fn tick(&self, world: &Arc<World>, mut moving: Vec<&Arc<dyn BlockEntity>>) {
        if self.len.load(Ordering::Relaxed) == 0 && moving.is_empty() {
            return;
        }
        // Unloaded chunks drop their block entities without removing them. Look them up before
        // taking the lock: World::get_block_entity holds block_entities while it takes the lock.
        let mut dead: Vec<(BlockPos, u64)> = self
            .order
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(pos, created)| (*pos, *created))
            .collect();
        dead.retain(|(pos, _)| world.get_live_block_entity(pos).is_none());
        let mut order = self
            .order
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, created) in &dead {
            // A piston that tracked the position again in between keeps its new order.
            if order.get(pos) == Some(created) {
                order.remove(pos);
                self.unindex(pos);
            }
        }
        self.len.store(order.len(), Ordering::Relaxed);
        moving.sort_by_key(|block_entity| {
            let pos = block_entity.get_position();
            let created = order.get(&pos).copied().unwrap_or(RESTORED);
            (created, pos.0.y, pos.0.z, pos.0.x)
        });
        // Ticking removes finished moving blocks, which takes the lock again.
        drop(order);
        // A chunk that loaded again in between restored its moving block before the removal.
        for (pos, _) in dead {
            if world
                .get_live_block_entity(&pos)
                .is_some_and(|live| Self::is_moving_block(live.as_ref()))
            {
                self.track_restored(pos);
            }
        }
        for block_entity in moving {
            // Vanilla skips a block entity removed earlier in the same tick.
            let live = world
                .get_live_block_entity(&block_entity.get_position())
                .is_some_and(|live| {
                    std::ptr::addr_eq(Arc::as_ptr(&live), Arc::as_ptr(block_entity))
                });
            if live {
                block_entity.tick(world);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_util::math::vector3::Vector3;

    use super::*;

    fn unit_box_at(x: f64, y: f64, z: f64) -> BoundingBox {
        BoundingBox::new(
            Vector3::new(x, y, z),
            Vector3::new(x + 1.0, y + 1.0, z + 1.0),
        )
    }

    #[tokio::test]
    async fn template_pistons_tick_in_placement_order() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_nbt::compound::NbtCompound;
        use pumpkin_world::{chunk::ChunkData, generation::structure::template::BlockPlacer};
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let first = BlockPos::new(8, 64, 8);
        let second = first.west();
        world
            .level
            .loaded_chunks
            .insert(first.chunk_position(), ChunkData::empty_sync(0, 0));
        let mut placer = crate::world::block_placer::WorldBlockPlacer::new(&world);
        for pos in [first, second] {
            let mut tag = NbtCompound::new();
            tag.put_string("id", "minecraft:piston".to_owned());
            tag.put_int("x", pos.0.x);
            tag.put_int("y", pos.0.y);
            tag.put_int("z", pos.0.z);
            placer.set_block_with_nbt(&pos.0, Block::MOVING_PISTON.default_state, tag);
        }
        let order = world.moving_blocks.order.read().unwrap().clone();
        assert!(order[&first] > RESTORED);
        assert!(order[&second] > order[&first]);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn near_reaches_across_chunk_borders() {
        let moving = MovingBlocks::default();
        let east = BlockPos::new(16, 64, 3);
        let west = BlockPos::new(-1, 64, 3);
        moving.track(east);
        moving.track_restored(west);

        // Both are one block outside the box, in the neighbouring chunks.
        assert_eq!(moving.near(&unit_box_at(15.0, 64.0, 3.0)), vec![east]);
        assert_eq!(moving.near(&unit_box_at(0.0, 64.0, 3.0)), vec![west]);
        // Two blocks away is out of reach.
        assert!(moving.near(&unit_box_at(14.0, 64.0, 3.0)).is_empty());
        assert!(moving.near(&unit_box_at(15.0, 66.0, 3.0)).is_empty());

        moving.untrack(&east);
        assert!(moving.near(&unit_box_at(15.0, 64.0, 3.0)).is_empty());
        assert_eq!(
            moving.by_chunk.len(),
            1,
            "an emptied chunk leaves the index"
        );
    }

    #[test]
    fn near_with_a_box_wider_than_the_index_walks_the_index() {
        let moving = MovingBlocks::default();
        let far = BlockPos::new(1000, 70, -1000);
        moving.track(far);
        moving.track(BlockPos::new(5000, 70, 5000));

        let wide = BoundingBox::new(
            Vector3::new(-2000.0, 0.0, -2000.0),
            Vector3::new(2000.0, 128.0, 2000.0),
        );
        assert_eq!(moving.near(&wide), vec![far]);
    }
}
