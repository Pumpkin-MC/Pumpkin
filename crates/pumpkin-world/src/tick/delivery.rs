//! A chunk with due updates stays loaded through its last callback. A dropped
//! dispatch restores only the updates that never reached a callback.

use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};

use dashmap::DashMap;
use pumpkin_data::{Block, fluid::Fluid};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxBuildHasher, FxHashMap};

use super::OrderedTick;
use crate::{
    chunk::{ChunkData, io::Dirtiable},
    level::{Level, SyncChunk, TickData},
};

pub type TickReservations = Arc<Mutex<FxHashMap<Vector2<i32>, usize>>>;

/// Takes back one reservation of `pos`.
pub fn release(reserved: &mut FxHashMap<Vector2<i32>, usize>, pos: Vector2<i32>) {
    if let Some(count) = reserved.get_mut(&pos) {
        *count -= 1;
        if *count == 0 {
            reserved.remove(&pos);
        }
    }
}

pub struct Delivery {
    reserved: TickReservations,
    loaded: Arc<DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>>,
    scheduled: crate::level::ScheduledChunks,
    blocks: Vec<OrderedTick<&'static Block>>,
    fluids: Vec<OrderedTick<&'static Fluid>>,
    sources: Vec<Weak<ChunkData>>,
    started: Vec<AtomicBool>,
}

/// A scheduled update can move between region batches before it runs.
/// Every copy refers to the same entry in the collection.
#[derive(Clone)]
pub struct TickClaim {
    delivery: Arc<Delivery>,
    index: usize,
}

impl TickClaim {
    /// Returns true for the first caller to start this update.
    #[must_use]
    pub fn start(&self) -> bool {
        !self.delivery.started[self.index].swap(true, Ordering::Relaxed)
    }
}

impl TickData {
    // A late region can sample independently while another region uses the
    // cell cache. Only queue advancement and unload need the same lock.
    pub(crate) fn collect(level: &Level, commit: impl FnOnce(&mut Self)) -> Self {
        let mut ticks = Self::default();
        ticks.sources = Some(Vec::new());
        let mut reserved = level
            .tick_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        commit(&mut ticks);
        let count = ticks.block_ticks.len() + ticks.fluid_ticks.len();
        if let Some(sources) = ticks.sources.take()
            && count > 0
        {
            for pos in ticks
                .block_ticks
                .iter()
                .map(|tick| tick.position)
                .chain(ticks.fluid_ticks.iter().map(|tick| tick.position))
            {
                *reserved.entry(pos.chunk_position()).or_default() += 1;
            }
            ticks.delivery = Some(Arc::new(Delivery {
                reserved: level.tick_reservations.clone(),
                loaded: level.loaded_chunks.clone(),
                scheduled: level.scheduled_chunks.clone(),
                blocks: ticks.block_ticks.clone(),
                fluids: ticks.fluid_ticks.clone(),
                sources,
                started: (0..count).map(|_| AtomicBool::new(false)).collect(),
            }));
        }
        ticks
    }

    /// The index refers to the original block collection order.
    #[must_use]
    pub fn block_claim(&self, index: usize) -> Option<TickClaim> {
        let delivery = self.delivery.as_ref()?;
        delivery.blocks.get(index)?;
        Some(TickClaim {
            delivery: delivery.clone(),
            index,
        })
    }

    /// The index refers to the original fluid collection order.
    #[must_use]
    pub fn fluid_claim(&self, index: usize) -> Option<TickClaim> {
        let delivery = self.delivery.as_ref()?;
        delivery.fluids.get(index)?;
        Some(TickClaim {
            delivery: delivery.clone(),
            index: delivery.blocks.len() + index,
        })
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        let mut reserved = self
            .reserved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut release = |index: usize, pos: Vector2<i32>| {
            if !self.started[index].load(Ordering::Relaxed)
                && let Some(chunk) = self.loaded.get(&pos)
                // Regeneration can replace the chunk without unloading it.
                && self.sources[index].as_ptr() == Arc::as_ptr(chunk.value())
            {
                if let Some(tick) = self.blocks.get(index) {
                    chunk.block_ticks.restore_due(tick);
                } else {
                    let tick = &self.fluids[index - self.blocks.len()];
                    chunk.fluid_ticks.restore_due(tick);
                }
                chunk.mark_dirty(true);
                self.scheduled
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(pos);
            }
            self::release(&mut reserved, pos);
        };
        for (index, tick) in self.blocks.iter().enumerate() {
            release(index, tick.position.chunk_position());
        }
        for (index, tick) in self.fluids.iter().enumerate() {
            release(self.blocks.len() + index, tick.position.chunk_position());
        }
    }
}
