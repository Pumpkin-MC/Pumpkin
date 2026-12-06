//! Bounded observations shared by world workers and the server's metrics collector.
use crossbeam::queue::ArrayQueue;
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub const GENERATION_STAGES: [&str; 12] = [
    "none",
    "empty",
    "biomes",
    "structure_starts",
    "structure_references",
    "noise",
    "surface",
    "carvers",
    "features",
    "lighting",
    "spawn",
    "full",
];

#[derive(Clone, Copy)]
pub enum Work {
    Generation,
    Loading,
    Saving,
    QueueWait,
    Serialization,
    Deserialization,
    Compression,
    Transmission,
    BlockTick,
    FluidTick,
    RandomTick,
    Redstone,
    Lighting,
    Explosion,
    Collision,
    Weather,
    Border,
    LoadingWait,
    SavingWait,
}

impl Work {
    pub const LABELS: [&str; 19] = [
        "generation",
        "loading",
        "saving",
        "generation_queue_wait",
        "serialization",
        "deserialization",
        "compression",
        "transmission",
        "block_tick",
        "fluid_tick",
        "random_tick",
        "redstone",
        "lighting",
        "explosion",
        "collision",
        "weather",
        "border",
        "loading_queue_wait",
        "saving_queue_wait",
    ];
}

#[derive(Clone, Copy)]
pub enum Event {
    Generated,
    Loaded,
    Unloaded,
    CacheHit,
    CacheMiss,
    BlockTicks,
    BlockUpdates,
    NeighborUpdates,
    DroppedSamples,
}

impl Event {
    pub const LABELS: [&str; 9] = [
        "generated",
        "loaded",
        "unloaded",
        "cache_hit",
        "cache_miss",
        "block_ticks",
        "block_updates",
        "neighbor_updates",
        "dropped_samples",
    ];
}

#[derive(Clone, Copy)]
pub enum Timing {
    Work(Work, Duration),
    GenerationStage(usize, Duration),
}

pub struct WorldMetrics {
    pub timings: ArrayQueue<Timing>,
    pub totals: [AtomicU64; Event::LABELS.len()],
}

impl Default for WorldMetrics {
    fn default() -> Self {
        Self {
            timings: ArrayQueue::new(16_384),
            totals: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl WorldMetrics {
    pub fn count(&self, event: Event, count: usize) {
        self.totals[event as usize].fetch_add(count as u64, Ordering::Relaxed);
    }

    pub fn record(&self, timing: Timing) {
        if self.timings.push(timing).is_err() {
            self.count(Event::DroppedSamples, 1);
        }
    }

    pub fn start(&self, stage: Work) -> Timer<'_> {
        Timer {
            metrics: self,
            stage,
            start: Instant::now(),
        }
    }
}

pub struct Timer<'a> {
    metrics: &'a WorldMetrics,
    stage: Work,
    start: Instant,
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        self.metrics
            .record(Timing::Work(self.stage, self.start.elapsed()));
    }
}
