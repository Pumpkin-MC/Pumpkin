//! Runtime light engine: re-derives light around block changes in the running world.

use crate::chunk::ChunkData;
use crate::level::Level;
use crate::lighting::chunk_access::{ChunkCursor, VerticalInChunk};
use crossbeam::queue::SegQueue;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockStateId;
use pumpkin_util::math::position::BlockPos;
use rustc_hash::{FxBuildHasher, FxHashSet};
use std::sync::{Arc, Mutex};

mod block;
mod sky;
#[cfg(test)]
mod tests;

/// One `drain_queued` slice per `ServerLevel.tick`. Vanilla `LightEngine.runLightUpdates`
/// empties the queues; `ThreadedLevelLightEngine` does that on the light thread.
/// Leftover is visible as delayed shadows after mining, placing, or a chunk-border sky refill.
const LIGHT_UPDATES_PER_PASS: i32 = 16_384;

/// Vanilla `LightEngine.MIN_QUEUE_SIZE`, what `blockNodesToCheck` trims back to.
const SEEN_RETAINED_CAPACITY: usize = 512;

/// A queued increase. Vanilla `LightEngine.QueueEntry` without the direction bits.
#[derive(Clone, Copy)]
struct Increase {
    level: u8,
    /// Vanilla `FLAG_INCREASE_FROM_EMISSION`: the cell's own emission, written when the entry
    /// is popped, so the decreases queued before it cannot zero it again.
    from_emission: bool,
}

/// One propagation step for a popped queue entry.
type Propagate<T> = fn(&DynamicLightEngine, &mut ChunkCursor, &BlockPos, T);

pub struct DynamicLightEngine {
    block_decrease: SegQueue<(BlockPos, u8)>,
    block_increase: SegQueue<(BlockPos, Increase)>,
    sky_decrease: SegQueue<(BlockPos, u8)>,
    sky_increase: SegQueue<(BlockPos, Increase)>,
    /// Positions whose light has to be re-derived. Vanilla `LightEngine.blockNodesToCheck`
    nodes_to_check: SegQueue<BlockPos>,
    /// Serialises the flood, and only the flood: two concurrent [`Self::drain_queued`]
    /// would ping-pong between the decrease and the increase loop and never settle.
    /// Holds [`Self::check_pending_nodes`]' set of seen positions, kept between drains so a
    /// drain does not allocate one.
    propagate_lock: Mutex<FxHashSet<BlockPos>>,
}

impl DynamicLightEngine {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            block_decrease: SegQueue::new(),
            block_increase: SegQueue::new(),
            sky_decrease: SegQueue::new(),
            sky_increase: SegQueue::new(),
            nodes_to_check: SegQueue::new(),
            propagate_lock: Mutex::new(FxHashSet::with_hasher(FxBuildHasher)),
        }
    }

    #[must_use]
    pub fn queues_empty(&self) -> bool {
        self.nodes_to_check.is_empty()
            && self.block_decrease.is_empty()
            && self.block_increase.is_empty()
            && self.sky_decrease.is_empty()
            && self.sky_increase.is_empty()
    }

    /// Vanilla `Level.setBlock` -> `LightEngine.checkBlock`: enqueue only, lock-free
    /// (see [`Self::propagate_lock`]). Flood is [`Self::drain_queued`].
    pub fn update_lighting_at(&self, pos: BlockPos) {
        self.nodes_to_check.push(pos);
    }

    /// Re-derives the light at every position queued since the last drain, each one once.
    /// Budgeted like the flood passes. A bulk edit or sky refill can queue far more than
    /// one tick should re-derive in a single `World::tick`, so the rest carries over as
    /// leftover rather than being drained unconditionally.
    fn check_pending_nodes(
        &self,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        seen: &mut FxHashSet<BlockPos>,
    ) {
        let config = cursor.level.lighting_config;
        let has_skylight = cursor.level.world_gen().dimension().has_skylight;
        while *budget > 0 {
            let Some(pos) = self.nodes_to_check.pop() else {
                break;
            };
            if !seen.insert(pos) {
                continue;
            }
            *budget -= 1;
            match config {
                LightingEngineConfig::Default => {
                    // Block light needs its luminance, sky light its opacity, and nothing in
                    // between changes the block.
                    let state = cursor.block_state(&pos);
                    self.check_block_node(cursor, pos, state);
                    // Must run before the sky pass: it reads the cut height this may invalidate.
                    Self::refresh_sky_cut_after_change(cursor, &pos);
                    if has_skylight {
                        self.check_sky_node(cursor, pos, state);
                    }
                }
                // Pumpkin config, not vanilla: whole world fullbright / pitch black.
                LightingEngineConfig::Full | LightingEngineConfig::Dark => {
                    let level = if config == LightingEngineConfig::Full {
                        15
                    } else {
                        0
                    };
                    cursor.set_block_light(&pos, level);
                    Self::refresh_sky_cut_after_change(cursor, &pos);
                    cursor.set_sky_light(&pos, level);
                }
            }
        }
    }

    /// Vanilla `LightEngine.runLightUpdates`. One budgeted slice per tick so a sky
    /// refill into newly loaded chunks cannot dump the leftover onto the first `setBlock`.
    pub fn drain_queued(&self, level: &Arc<Level>) {
        if !self.queues_empty() {
            let mut seen = self
                .propagate_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut budget = LIGHT_UPDATES_PER_PASS;
            // One cursor for the whole pass: consecutive queue entries almost always
            // sit in the same chunk, so the hit rate climbs well beyond what a single
            // operation on its own could reach.
            let mut cursor = ChunkCursor::new(level);
            self.check_pending_nodes(&mut cursor, &mut budget, &mut seen);
            // Vanilla trims `blockNodesToCheck` back to 512 after a burst.
            seen.clear();
            seen.shrink_to(SEEN_RETAINED_CAPACITY);
            self.drain_alternating(
                &mut cursor,
                &mut budget,
                (&self.block_decrease, Self::propagate_block_light_decrease),
                (&self.block_increase, Self::propagate_block_light_increase),
            );
            self.drain_alternating(
                &mut cursor,
                &mut budget,
                (&self.sky_decrease, Self::propagate_sky_light_decrease),
                (&self.sky_increase, Self::propagate_sky_light_increase),
            );
        }
    }

    /// Vanilla `LightEngine.propagateIncreases`: the level an increase spreads and the block it
    /// spreads from, or `None` when the cell has moved off the queued level since, so the entry
    /// is stale. A newer entry covers a cell that rose, and a cell a decrease zeroed has nothing
    /// left to spread.
    fn increase_source(
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        entry: Increase,
        block_light: bool,
    ) -> Option<(u8, BlockStateId)> {
        let (chunk, cell) = cursor.resolve(pos)?;
        let mut stored = if block_light {
            ChunkCursor::block_light_at(chunk, cell)?
        } else {
            ChunkCursor::sky_light_at(chunk, cell)
        };
        let state_id = ChunkCursor::state_id_at(chunk, cell);
        if entry.from_emission && stored < entry.level {
            // Vanilla drains every queue in one run, so its emitter is still there. The budget
            // can carry this entry into a later tick, after the emitter is gone.
            if crate::lighting::luminance_of(state_id) < entry.level {
                return None;
            }
            if !ChunkCursor::write_light_at(chunk, cell, entry.level, true) {
                return None;
            }
            stored = entry.level;
        }
        (stored == entry.level).then_some((stored, state_id))
    }

    /// Runs `visit` for the six neighbours of `pos` that sit in a loaded chunk.
    ///
    /// Offset, resolve and skip stood in all four propagation loops. Vanilla treats a
    /// missing chunk as `Blocks.BEDROCK` (opaque); skipping it here means a write that
    /// cannot land never re-queues, stay bright or dark until the neighbour loads.
    fn for_each_neighbor(
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        mut visit: impl FnMut(&ChunkData, VerticalInChunk, BlockPos, BlockDirection),
    ) {
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());
            let Some((chunk, cell)) = cursor.resolve(&neighbor_pos) else {
                continue;
            };
            visit(chunk, cell, neighbor_pos, dir);
        }
    }

    /// Drains one queue until it runs dry or the budget is spent, and reports how many
    /// entries it processed.
    fn drain_queue<T>(
        &self,
        queue: &SegQueue<(BlockPos, T)>,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        propagate: Propagate<T>,
    ) -> i32 {
        let mut updates = 0;
        while *budget > 0 {
            let Some((pos, entry)) = queue.pop() else {
                break;
            };
            *budget -= 1;
            propagate(self, cursor, &pos, entry);
            updates += 1;
        }
        updates
    }

    /// Alternates a decrease and an increase queue until neither moves any more.
    fn drain_alternating<D, I>(
        &self,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        decrease: (&SegQueue<(BlockPos, D)>, Propagate<D>),
        increase: (&SegQueue<(BlockPos, I)>, Propagate<I>),
    ) {
        while *budget > 0 {
            let decreased = self.drain_queue(decrease.0, cursor, budget, decrease.1);
            let increased = self.drain_queue(increase.0, cursor, budget, increase.1);
            if decreased == 0 && increased == 0 {
                break;
            }
        }
    }

    // Public API for querying light levels. These methods are synchronous and may block if the
    // chunk is not loaded.

    pub fn get_block_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> Option<u8> {
        ChunkCursor::new(level).block_light(position)
    }

    pub fn get_sky_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> u8 {
        ChunkCursor::new(level).sky_light(position)
    }

    /// `Err` if the write cannot land (chunk not loaded or Y outside the
    /// chunk height).
    pub fn set_block_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        if ChunkCursor::new(level).set_block_light(position, light_level) {
            Ok(())
        } else {
            Err("chunk not loaded or Y outside chunk height".to_string())
        }
    }

    pub fn set_sky_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        if ChunkCursor::new(level).set_sky_light(position, light_level) {
            Ok(())
        } else {
            Err("chunk not loaded or Y outside chunk height".to_string())
        }
    }
}

impl Default for DynamicLightEngine {
    fn default() -> Self {
        Self::new()
    }
}
