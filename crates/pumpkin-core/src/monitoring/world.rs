use crate::server::Server;
use metrics::{
    Counter, Gauge, Histogram, counter, describe_counter, describe_gauge, describe_histogram,
    gauge, histogram,
};
use pumpkin_world::monitoring::{Event, GENERATION_STAGES, Timing, Work, WorldMetrics};
use std::sync::{Arc, atomic::Ordering};

const COUNTS: [&str; 6] = [
    "loaded_chunks",
    "ticking_chunks",
    "tickets",
    "dirty_chunks",
    "scheduled_ticks",
    "pending_block_updates",
];

pub struct WorldCollector {
    pub metrics: Arc<WorldMetrics>,
    timings: [Histogram; Work::LABELS.len()],
    stages: [Histogram; GENERATION_STAGES.len()],
    totals: [Counter; Event::LABELS.len()],
    counts: [Gauge; COUNTS.len()],
    queues: [Gauge; 4],
    lighting_queue: Gauge,
}

impl WorldCollector {
    pub(super) fn register() -> Self {
        describe_histogram!(
            "pumpkin_world_operation_duration_seconds",
            "Duration of chunk and world operations in seconds."
        );
        describe_histogram!(
            "pumpkin_chunk_generation_stage_duration_seconds",
            "Duration of each chunk generation stage in seconds."
        );
        describe_counter!(
            "pumpkin_world_events_total",
            "World operation results and events."
        );
        describe_gauge!(
            "pumpkin_world_objects",
            "Current chunk and world object counts."
        );
        describe_gauge!(
            "pumpkin_chunk_queue_depth",
            "Current queued chunk tasks or I/O batches."
        );
        describe_gauge!(
            "pumpkin_world_lighting_queue_depth",
            "Queued runtime light propagation entries."
        );
        Self {
            metrics: Arc::new(WorldMetrics::default()),
            timings: Work::LABELS.map(|stage| histogram!("pumpkin_world_operation_duration_seconds", "stage" => stage)),
            stages: GENERATION_STAGES.map(|stage| histogram!("pumpkin_chunk_generation_stage_duration_seconds", "stage" => stage)),
            totals: Event::LABELS.map(|event| counter!("pumpkin_world_events_total", "event" => event)),
            counts: COUNTS.map(|kind| gauge!("pumpkin_world_objects", "kind" => kind)),
            queues: ["generation", "loading", "saving", "rayon_generation"].map(|queue| gauge!("pumpkin_chunk_queue_depth", "queue" => queue)),
            lighting_queue: gauge!("pumpkin_world_lighting_queue_depth"),
        }
    }

    pub(super) fn collect(&self) {
        for (handle, total) in self.totals.iter().zip(&self.metrics.totals) {
            handle.absolute(total.load(Ordering::Relaxed));
        }
        for _ in 0..self.metrics.timings.len() {
            match self.metrics.timings.pop() {
                Some(Timing::Work(work, sample)) => self.timings[work as usize].record(sample),
                Some(Timing::GenerationStage(stage, sample)) => self.stages[stage].record(sample),
                None => break,
            }
        }
    }

    pub(super) fn sample(&self, server: &Server) {
        let mut counts = [0; COUNTS.len()];
        let mut queues = [0; 4];
        let mut lighting = 0;
        for world in server.worlds.load().iter() {
            let level = &world.level;
            let active = world
                .active_chunks
                .try_read()
                .ok()
                .map(|active| active.clone());
            for entry in level.loaded_chunks.iter() {
                counts[0] += 1;
                counts[1] += usize::from(
                    active
                        .as_ref()
                        .is_some_and(|active| active.contains(entry.key())),
                );
                let chunk = entry.value();
                counts[3] += usize::from(chunk.dirty.load(Ordering::Relaxed));
                counts[4] += chunk.block_ticks.pending_count() + chunk.fluid_ticks.pending_count();
            }
            if let Ok(loading) = level.chunk_loading.try_lock() {
                counts[2] += loading.ticket.values().map(Vec::len).sum::<usize>();
            }
            counts[5] += world.pending_block_updates();
            for (total, depth) in queues.iter_mut().zip(&level.monitoring_chunk_queues) {
                *total += depth.load(Ordering::Relaxed);
            }
            lighting += level.light_engine.pending_count();
        }
        for (gauge, value) in self
            .counts
            .iter()
            .zip(counts)
            .chain(self.queues.iter().zip(queues))
        {
            gauge.set(value as f64);
        }
        self.lighting_queue.set(lighting as f64);
    }
}
