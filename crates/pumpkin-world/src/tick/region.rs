//! This module collects scheduled block and fluid updates and samples
//! positions for random ticks.
//!
//! A chunk can have a scheduled fluid update even when it is too far from
//! a player to receive random ticks. The collector therefore looks at both
//! the active chunks and the chunks with scheduled updates. When a gameplay
//! region falls behind, it skips that region in both sets. Otherwise the
//! fluid update could come due before the region can run it.
//!
//! # Sampling by cell
//!
//! Each cell covers 32 by 32 chunks. The collector keeps the same cells and
//! reuses their buffers across ticks. These cells can be sampled separately
//! even when they belong to one [gameplay region](crate::region). The cell
//! owners protect the collector's state. The world acquires the gameplay
//! regions later, when it runs the callbacks.
//!
//! Each active, loaded chunk gets a seed in iteration order. Workers can
//! finish in any order because the collector puts the samples back in the
//! original chunk order. This gives each chunk its own random sequence,
//! which differs from the single stream used by serial collection.
//!
//! # Advancing scheduled ticks
//!
//! Sampling only reads the chunks. Advancing a scheduled tick queue removes
//! the entries that are due, so the collector waits for all batches to
//! succeed before advancing any queue. This lets the level retry a failed
//! collection serially without losing updates or counting a delay twice.
//! If a chunk was replaced during sampling, the collector samples the new
//! chunk with the original seed and uses its queues.

use std::{
    num::NonZeroUsize,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use dashmap::{DashMap, DashSet};
use pumpkin_data::block_properties::has_random_ticks;
use pumpkin_scheduler::{CpuExecutor, CpuWorkClass, RegionOwner, SchedulerError};
use pumpkin_util::{
    math::{position::BlockPos, vector2::Vector2},
    random::{RandomImpl, xoroshiro128::Xoroshiro},
};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use tokio::sync::Semaphore;

use super::ChunkTickMerge;
use crate::{
    chunk::{ChunkData, io::Dirtiable, palette::has_random_ticking_fluid},
    level::{RandomTickSample, SyncChunk, TickData},
    region::{DeferredRegions, cell_at, next_region_route},
};

const MAXIMUM_REGIONS: usize = 4096;
const REGION_BYTES: usize = 64 * 1024 * 1024;
const WORLD_BYTES: usize = 256 * 1024 * 1024;
const INLINE_SAMPLES: usize = 4096;
static TICK_WORKERS: OnceLock<Result<TickWorkerPool, String>> = OnceLock::new();

type LoadedChunks = DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>;

/// Limits the number of chunk-sampling jobs submitted to the shared CPU worker pool.
struct TickWorkerPool {
    executor: CpuExecutor,
    job_slots: Arc<Semaphore>,
    #[cfg(test)]
    max_concurrent_jobs: usize,
}

impl TickWorkerPool {
    fn get() -> Result<&'static Self, SchedulerError> {
        TICK_WORKERS
            .get_or_init(|| {
                let threads = std::thread::available_parallelism()
                    .map_or(1, NonZeroUsize::get)
                    .clamp(1, 4);
                Ok(Self {
                    executor: CpuExecutor::shared(CpuWorkClass::Simulation)
                        .map_err(|err| err.to_string())?,
                    job_slots: Arc::new(Semaphore::new(threads)),
                    #[cfg(test)]
                    max_concurrent_jobs: threads,
                })
            })
            .as_ref()
            .map_err(|err| SchedulerError::Backend(err.clone()))
    }
}

struct ChunkTickBatch {
    position: Vector2<i32>,
    chunk: SyncChunk,
    random_ticks: bool,
    resample_sections: Option<usize>,
    scheduled: bool,
    seed: u64,
    samples: std::ops::Range<usize>,
}

#[derive(Default)]
struct RegionTickBatch {
    chunks: Vec<ChunkTickBatch>,
    samples: Vec<RandomTickSample>,
    // Keep the batch counted against memory limits until its buffers are dropped.
    memory_permit: Option<TickBytePermit>,
}

impl RegionTickBatch {
    fn trim_sample_buffer(&mut self, bytes: usize) {
        let chunk_bytes = self.chunks.capacity() * size_of::<ChunkTickBatch>();
        if self.samples.capacity() * size_of::<RandomTickSample>() > bytes - chunk_bytes {
            self.samples = Vec::new();
        }
    }
}

#[derive(Clone, Copy)]
struct TickBatchCost {
    bytes: usize,
    estimated_samples: usize,
}

/// Tracks memory held by sampling jobs and their results for one cell.
#[derive(Default)]
struct TickMemoryUsage {
    buffered_bytes: Arc<AtomicUsize>,
}

type TickOwner = RegionOwner<TickMemoryUsage>;

/// Accounts for a batch's buffers until the last worker or result releases them.
///
/// A worker can outlive its cell. Keeping the counters here prevents cell
/// retirement from freeing the batch's space in the world budget too early.
struct TickBytePermit {
    world: Arc<AtomicUsize>,
    region: Arc<AtomicUsize>,
    bytes: usize,
}

impl TickBytePermit {
    fn acquire(
        world: &Arc<AtomicUsize>,
        owner: &TickOwner,
        bytes: usize,
    ) -> Result<Self, SchedulerError> {
        let region = owner.step(owner.route(), None, |state, _| state.buffered_bytes.clone())?;
        let reserve = |used: &AtomicUsize, maximum: usize| {
            used.try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes).filter(|used| *used <= maximum)
            })
        };
        reserve(world, WORLD_BYTES).map_err(|_| SchedulerError::QueueBytesFull {
            domain: owner.domain(),
        })?;
        if reserve(&region, REGION_BYTES).is_err() {
            world.fetch_sub(bytes, Ordering::Release);
            return Err(SchedulerError::QueueBytesFull {
                domain: owner.domain(),
            });
        }
        Ok(Self {
            world: world.clone(),
            region,
            bytes,
        })
    }
}

impl Drop for TickBytePermit {
    fn drop(&mut self) {
        self.region.fetch_sub(self.bytes, Ordering::Release);
        self.world.fetch_sub(self.bytes, Ordering::Release);
    }
}

/// Chunk inputs waiting to be sampled, with their memory already counted against the limits.
type PendingTickBatch = (TickOwner, RegionTickBatch, TickBatchCost);

enum TickTask {
    Ready(RegionTickBatch),
    Pending(
        std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<RegionTickBatch, SchedulerError>> + Send>,
        >,
    ),
}

struct TickCell {
    position: Vector2<i32>,
    owner: TickOwner,
    batch: RegionTickBatch,
    next_chunk: usize,
}

/// Caches each chunk position and its cell index in iteration order. When the
/// order stays the same, the next tick can skip the hash lookup. The cache
/// drops chunk references between ticks so unloaded chunks can be freed.
#[derive(Default)]
struct TickRegions {
    cells: Vec<TickCell>,
    indices: FxHashMap<Vector2<i32>, usize>,
    membership: Vec<(Vector2<i32>, usize)>,
}

impl TickRegions {
    fn add(&mut self, rank: usize, input: ChunkTickBatch) -> Result<(), SchedulerError> {
        if let Some(&(pos, index)) = self.membership.get(rank)
            && pos == input.position
        {
            self.cells[index].batch.chunks.push(input);
            return Ok(());
        }
        let cell = cell_at(input.position);
        let index = match self.indices.entry(cell) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let index = self.cells.len();
                self.cells.push(TickCell {
                    position: cell,
                    owner: RegionOwner::new(next_region_route()?, TickMemoryUsage::default()),
                    batch: RegionTickBatch::default(),
                    next_chunk: 0,
                });
                entry.insert(index);
                index
            }
        };
        if let Some(slot) = self.membership.get_mut(rank) {
            *slot = (input.position, index);
        } else {
            self.membership.push((input.position, index));
        }
        self.cells[index].batch.chunks.push(input);
        Ok(())
    }

    fn retire_empty_cells(&mut self) {
        if self.cells.iter().all(|cell| !cell.batch.chunks.is_empty()) {
            return;
        }
        self.cells.retain(|cell| {
            if cell.batch.chunks.is_empty() {
                cell.owner.stop();
                return false;
            }
            true
        });
        self.indices.clear();
        for (index, cell) in self.cells.iter().enumerate() {
            self.indices.insert(cell.position, index);
        }
        for (pos, index) in &mut self.membership {
            *index = self.indices[&cell_at(*pos)];
        }
    }
}

/// Collects one level's chunk ticks and retains the cell layout between ticks.
///
/// Use [`Self::tick_sync`] on a simulation worker or [`Self::tick`] from an
/// asynchronous task. Both return the work to run in [`TickData`]. The
/// caller is responsible for running the callbacks under the appropriate
/// gameplay regions.
///
/// One collector at a time may use the cell cache. The level can sample
/// an independent batch serially while the cache is busy. Both paths
/// reserve the affected chunks before advancing their queues.
pub struct RegionTickScheduler {
    tick_lock: Arc<Semaphore>,
    regions: Mutex<TickRegions>,
    buffered_bytes: Arc<AtomicUsize>,
}

impl Default for RegionTickScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionTickScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tick_lock: Arc::new(Semaphore::new(1)),
            regions: Mutex::default(),
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Waits for the previous collection and offloads large batches to simulation workers.
    ///
    /// `active` determines which loaded chunks receive random ticks. Include
    /// every chunk with pending block or fluid updates in `scheduled`, even
    /// when it lies outside `active`.
    pub async fn tick(
        &self,
        loaded: Arc<LoadedChunks>,
        scheduled: Arc<DashSet<Vector2<i32>>>,
        active: &FxHashSet<Vector2<i32>>,
        speed: i64,
        seed: u64,
    ) -> Result<TickData, SchedulerError> {
        let tick_guard = self
            .tick_lock
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| SchedulerError::Stopped)?;
        // A cancelled caller can leave sampling jobs on the CPU pool. The last
        // job releases the permit so shutdown also waits for those jobs.
        let tick_guard = Arc::new(tick_guard);
        let result = self
            .run_tick(loaded, scheduled, active, speed, seed, &tick_guard)
            .await;
        if result.is_err() {
            self.clear_owners();
        }
        result
    }

    async fn run_tick(
        &self,
        loaded: Arc<LoadedChunks>,
        scheduled: Arc<DashSet<Vector2<i32>>>,
        active: &FxHashSet<Vector2<i32>>,
        speed: i64,
        seed: u64,
        tick_guard: &Arc<tokio::sync::OwnedSemaphorePermit>,
    ) -> Result<TickData, SchedulerError> {
        let (pending_batches, random_chunk_count) = self.collect_batches(
            &loaded,
            &scheduled,
            active.iter(),
            speed,
            seed,
            &DeferredRegions::default(),
        )?;
        let mut pending = Vec::with_capacity(pending_batches.len());
        for (owner, batch, cost) in pending_batches {
            let task = schedule_tick(&owner, batch, cost, speed, tick_guard)?;
            pending.push((owner, task));
        }
        // No region consumes scheduled queues until every read-only calculation succeeds.
        let mut batches = Vec::with_capacity(pending.len());
        let mut failure = None;
        let results =
            futures::future::join_all(pending.into_iter().map(|(owner, task)| async move {
                let batch = match task {
                    TickTask::Ready(batch) => Ok(batch),
                    TickTask::Pending(handle) => handle.await,
                };
                (owner, batch)
            }))
            .await;
        for (owner, batch) in results {
            match batch {
                Ok(batch) => batches.push((owner, batch)),
                Err(err) => failure = Some(err),
            }
        }
        if let Some(err) = failure {
            return Err(err);
        }
        Ok(self.finish_tick(batches, &loaded, &scheduled, random_chunk_count, speed))
    }

    fn collect_batches<'a>(
        &self,
        loaded: &LoadedChunks,
        scheduled: &DashSet<Vector2<i32>>,
        active: impl ExactSizeIterator<Item = &'a Vector2<i32>> + Clone,
        speed: i64,
        seed: u64,
        deferred: &DeferredRegions,
    ) -> Result<(Vec<PendingTickBatch>, usize), SchedulerError> {
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Chunks can stay loaded long after random ticks are disabled.
        // Keep their order, but release the buffers until there's work again.
        if regions.membership.len() == active.len()
            && scheduled.is_empty()
            && active
                .clone()
                .zip(&regions.membership)
                .all(|(pos, (previous, _))| {
                    pos == previous
                        && loaded.get(pos).is_some_and(|chunk| {
                            speed == 0
                                || chunk
                                    .section
                                    .randomly_ticking_mask
                                    .load()
                                    .iter()
                                    .all(|&word| word == 0)
                        })
                })
        {
            if regions
                .cells
                .first()
                .is_some_and(|cell| cell.batch.memory_permit.is_some())
            {
                for cell in &mut regions.cells {
                    cell.batch = RegionTickBatch::default();
                }
            }
            return Ok((Vec::new(), 0));
        }
        let random_chunk_count =
            collect_tick_inputs(&mut regions, loaded, scheduled, active, seed, deferred)?;
        if regions.cells.len() > MAXIMUM_REGIONS {
            return Err(SchedulerError::QueueFull {
                domain: regions.cells[MAXIMUM_REGIONS].owner.domain(),
            });
        }
        let mut retained = 0usize;
        let mut pending_batches = Vec::with_capacity(regions.cells.len());
        for cell in &mut regions.cells {
            let mut batch = std::mem::take(&mut cell.batch);
            // Release excess space when fewer chunks are active in this cell.
            if batch.chunks.capacity() > batch.chunks.len().max(4) * 2 {
                batch.chunks.shrink_to_fit();
            }
            let cost = tick_batch_cost(&batch.chunks, speed).ok_or_else(|| {
                SchedulerError::QueueBytesFull {
                    domain: cell.owner.domain(),
                }
            })?;
            retained = retained
                .checked_add(cost.bytes)
                .filter(|&bytes| bytes <= WORLD_BYTES)
                .ok_or_else(|| SchedulerError::QueueBytesFull {
                    domain: cell.owner.domain(),
                })?;
            if cost.bytes > REGION_BYTES {
                return Err(SchedulerError::QueueBytesFull {
                    domain: cell.owner.domain(),
                });
            }
            batch.trim_sample_buffer(cost.bytes);
            if batch
                .memory_permit
                .as_ref()
                .is_some_and(|permit| permit.bytes != cost.bytes)
            {
                batch.memory_permit = None;
            }
            pending_batches.push((cell.owner.clone(), batch, cost));
        }
        // When players move, one cell can gain chunks as another loses them.
        // Return the old reservations first so the order of the cells cannot
        // decide whether the new batches fit in the world budget.
        for (owner, batch, cost) in &mut pending_batches {
            if batch.memory_permit.is_none() {
                batch.memory_permit = Some(TickBytePermit::acquire(
                    &self.buffered_bytes,
                    owner,
                    cost.bytes,
                )?);
            }
        }
        Ok((pending_batches, random_chunk_count))
    }

    /// Collects ticks on the calling worker and splits large batches across Rayon.
    ///
    /// Returns [`SchedulerError::QueueFull`] during another collection
    /// and [`SchedulerError::Stopped`] after shutdown. The caller never waits
    /// for the collection lock while occupying a simulation worker.
    pub fn tick_sync(
        &self,
        loaded: &LoadedChunks,
        scheduled: &DashSet<Vector2<i32>>,
        active: &FxHashSet<Vector2<i32>>,
        speed: i64,
        seed: u64,
    ) -> Result<TickData, SchedulerError> {
        self.tick_sync_except(
            loaded,
            scheduled,
            active.iter(),
            speed,
            seed,
            &DeferredRegions::default(),
        )
    }

    pub(crate) fn tick_sync_except<'a>(
        &self,
        loaded: &LoadedChunks,
        scheduled: &DashSet<Vector2<i32>>,
        active: impl ExactSizeIterator<Item = &'a Vector2<i32>> + Clone,
        speed: i64,
        seed: u64,
        deferred: &DeferredRegions,
    ) -> Result<TickData, SchedulerError> {
        let _tick_guard = self.tick_lock.try_acquire().map_err(|err| match err {
            tokio::sync::TryAcquireError::Closed => SchedulerError::Stopped,
            tokio::sync::TryAcquireError::NoPermits => SchedulerError::QueueFull {
                domain: pumpkin_scheduler::ExecutionDomain::Global,
            },
        })?;
        let result = (|| {
            let (pending_batches, random_chunk_count) =
                self.collect_batches(loaded, scheduled, active, speed, seed, deferred)?;
            let estimated_samples = pending_batches.iter().fold(0usize, |total, (_, _, cost)| {
                total.saturating_add(cost.estimated_samples)
            });
            let sample = |(owner, batch, _): PendingTickBatch| {
                let batch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    owner.step(owner.route(), None, |_, _| sample_chunks(batch, speed))
                }))
                .map_err(|_| SchedulerError::Backend("region tick task panicked".into()))??;
                Ok((owner, batch))
            };
            // A cell with only a few chunks can take less time to sample than
            // it takes to wake a worker. Group small cells into larger tasks.
            let tasks = (estimated_samples / INLINE_SAMPLES).min(pending_batches.len());
            let batches: Result<Vec<_>, SchedulerError> = if tasks < 2 {
                pending_batches.into_iter().map(sample).collect()
            } else {
                use rayon::prelude::*;
                let cells_per_task = pending_batches.len() / tasks;
                pending_batches
                    .into_par_iter()
                    .with_min_len(cells_per_task)
                    .map(sample)
                    .collect()
            };
            Ok(self.finish_tick(batches?, loaded, scheduled, random_chunk_count, speed))
        })();
        if result.is_err() {
            self.clear_owners();
        }
        result
    }

    fn finish_tick(
        &self,
        mut batches: Vec<(TickOwner, RegionTickBatch)>,
        loaded: &LoadedChunks,
        scheduled: &DashSet<Vector2<i32>>,
        random_chunk_count: usize,
        speed: i64,
    ) -> TickData {
        if batches.is_empty() {
            return TickData::default();
        }
        let mut ticks = TickData::default();
        let mut due = ScheduledQueues::default();
        {
            for (owner, batch) in &mut batches {
                let committed = owner.step(owner.route(), None, |_, _token| {
                    commit_ticks(batch, loaded, scheduled, &mut due);
                });
                if let Err(err) = committed {
                    // The stopped owner did not run the update. Apply this batch before returning.
                    owner.stop();
                    let route = owner.route();
                    tracing::warn!("Region tick owner {route:?} stopped before commit: {err}");
                    commit_ticks(batch, loaded, scheduled, &mut due);
                }
            }
        }
        due.drain(loaded, scheduled, &mut ticks);
        ticks
            .random_ticks
            .reserve(batches.iter().map(|(_, batch)| batch.samples.len()).sum());
        {
            let mut regions = self
                .regions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Each cell kept its chunks in the order we visited them. Walk
            // that order again, taking the next chunk from each cell, so
            // parallel sampling cannot change the order of random ticks.
            let TickRegions {
                cells, membership, ..
            } = &mut *regions;
            for &(_, index) in &membership[..random_chunk_count] {
                let batch = &batches[index].1;
                let cursor = &mut cells[index].next_chunk;
                let input = &batch.chunks[*cursor];
                *cursor += 1;
                if let Some(limit) = input.resample_sections {
                    sample_seeded(
                        &input.chunk,
                        speed,
                        limit,
                        input.seed,
                        &mut ticks.random_ticks,
                    );
                } else {
                    ticks
                        .random_ticks
                        .extend_from_slice(&batch.samples[input.samples.clone()]);
                }
            }
            for (cell, (_, mut batch)) in cells.iter_mut().zip(batches) {
                cell.next_chunk = 0;
                batch.chunks.clear();
                batch.samples.clear();
                if let Some(permit) = &batch.memory_permit {
                    batch.trim_sample_buffer(permit.bytes);
                }
                cell.batch = batch;
            }
        }
        ticks
    }

    #[cfg(test)]
    pub fn region_count(&self) -> usize {
        self.regions.lock().unwrap().cells.len()
    }

    #[cfg(test)]
    fn owner_at(&self, cell: Vector2<i32>) -> TickOwner {
        let regions = self.regions.lock().unwrap();
        regions.cells[regions.indices[&cell]].owner.clone()
    }

    fn clear_owners(&self) {
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for cell in regions.cells.drain(..) {
            cell.owner.stop();
        }
        regions.indices.clear();
        regions.membership.clear();
    }

    /// A serial collection has one buffer. Divide its capacity evenly so a
    /// dense chunk early in the tick cannot consume every remaining sample.
    pub(crate) fn serial_sample_speed(sections: usize, speed: i64) -> i64 {
        let samples = REGION_BYTES / size_of::<RandomTickSample>();
        speed.min((samples / sections.max(1)) as i64)
    }

    /// Runs the serial fallback if the collection lock is available.
    ///
    /// Returns `None` without invoking `tick` if collection or shutdown has
    /// already taken the lock.
    pub fn run_serial<T>(&self, tick: impl FnOnce() -> T) -> Option<T> {
        let _permit = self.tick_lock.try_acquire().ok()?;
        self.clear_owners();
        Some(tick())
    }

    /// Waits for the current collection to finish, then retires the cell owners.
    pub async fn shutdown(&self) {
        if let Ok(_permit) = self.tick_lock.acquire().await {
            self.tick_lock.close();
            self.clear_owners();
        }
    }
}

fn collect_tick_inputs<'a>(
    regions: &mut TickRegions,
    loaded: &LoadedChunks,
    scheduled: &DashSet<Vector2<i32>>,
    active: impl Iterator<Item = &'a Vector2<i32>>,
    seed: u64,
    deferred: &DeferredRegions,
) -> Result<usize, SchedulerError> {
    let mut scheduled_positions: FxHashSet<_> = scheduled
        .iter()
        .map(|pos| *pos)
        .filter(|pos| !deferred.contains_chunk(*pos))
        .collect();
    let mut count = 0;
    let mut random = Xoroshiro::from_seed(seed);
    for position in active {
        if deferred.contains_chunk(*position) {
            continue;
        }
        if let Some(chunk) = loaded.get(position) {
            regions.add(
                count,
                ChunkTickBatch {
                    samples: 0..0,
                    resample_sections: None,
                    position: *position,
                    chunk: chunk.value().clone(),
                    random_ticks: true,
                    scheduled: scheduled_positions.remove(position),
                    seed: u64::from_ne_bytes(random.next_i64().to_ne_bytes()),
                },
            )?;
            count += 1;
        }
    }
    // Chunks with only scheduled updates need no slot in the random tick order.
    let random_chunk_count = count;
    for position in scheduled_positions {
        if let Some(chunk) = loaded.get(&position) {
            regions.add(
                count,
                ChunkTickBatch {
                    samples: 0..0,
                    resample_sections: None,
                    position,
                    chunk: chunk.value().clone(),
                    random_ticks: false,
                    scheduled: true,
                    seed: 0,
                },
            )?;
            count += 1;
        } else {
            // Remove the old marker before checking again, preserving a concurrent producer.
            scheduled.remove(&position);
            if let Some(chunk) = loaded.get(&position)
                && (chunk.block_ticks.has_ticks() || chunk.fluid_ticks.has_ticks())
            {
                scheduled.insert(position);
            }
        }
    }
    regions.membership.truncate(count);
    regions.retire_empty_cells();
    Ok(random_chunk_count)
}

fn schedule_tick(
    owner: &TickOwner,
    batch: RegionTickBatch,
    cost: TickBatchCost,
    speed: i64,
    tick_guard: &Arc<tokio::sync::OwnedSemaphorePermit>,
) -> Result<TickTask, SchedulerError> {
    // Tiny plugin-free calculations can finish in the owner's current turn.
    // Suspending through Tokio and Rayon costs more than sampling these batches.
    if cost.estimated_samples <= INLINE_SAMPLES {
        let batch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            owner.step(owner.route(), None, |_, _| sample_chunks(batch, speed))
        }))
        .map_err(|_| SchedulerError::Backend("region tick task panicked".into()))??;
        Ok(TickTask::Ready(batch))
    } else {
        Ok(TickTask::Pending(Box::pin(submit_tick(
            owner.clone(),
            batch,
            TickWorkerPool::get()?,
            speed,
            tick_guard.clone(),
        ))))
    }
}

fn tick_batch_cost(inputs: &Vec<ChunkTickBatch>, speed: i64) -> Option<TickBatchCost> {
    let speed = usize::try_from(speed).ok()?;
    // The mask can change before sampling starts. Use it to estimate CPU work,
    // but reserve enough memory for every section to become tickable.
    let mut sections = 0usize;
    let mut tickable = 0usize;
    for input in inputs {
        if input.random_ticks {
            sections = sections.checked_add(input.chunk.section.count)?;
            let mask = input.chunk.section.randomly_ticking_mask.load();
            tickable += mask
                .iter()
                .map(|word| word.count_ones() as usize)
                .sum::<usize>();
        }
    }
    let samples = sections.checked_mul(speed)?;
    let estimated_samples = tickable.saturating_mul(speed);
    let sample_capacity = if samples == 0 {
        0
    } else {
        samples.max(4).checked_next_power_of_two()?
    };
    let bytes = inputs
        .capacity()
        .checked_mul(size_of::<ChunkTickBatch>())?
        .checked_add(sample_capacity.checked_mul(size_of::<RandomTickSample>())?)?;
    Some(TickBatchCost {
        bytes,
        estimated_samples,
    })
}

fn sample_chunks(mut batch: RegionTickBatch, speed: i64) -> RegionTickBatch {
    for input in &mut batch.chunks {
        let start = batch.samples.len();
        if input.random_ticks {
            sample_seeded(
                &input.chunk,
                speed,
                input.chunk.section.count,
                input.seed,
                &mut batch.samples,
            );
        }
        input.samples = start..batch.samples.len();
    }
    batch
}

async fn submit_tick(
    owner: TickOwner,
    batch: RegionTickBatch,
    cpu: &'static TickWorkerPool,
    speed: i64,
    tick_guard: Arc<tokio::sync::OwnedSemaphorePermit>,
) -> Result<RegionTickBatch, SchedulerError> {
    let route = owner.route();
    let revision = owner.step(route, None, |_, token| token.revision())?;
    let permit = cpu
        .job_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| SchedulerError::Stopped)?;
    let batch = cpu
        .executor
        .run_single_threaded(move || {
            let _tick_guard = tick_guard;
            let _permit = permit;
            sample_chunks(batch, speed)
        })
        .await?;
    owner.step(route, Some(revision), |_, _| batch)
}

struct ScheduledChunk {
    position: Vector2<i32>,
    chunk: SyncChunk,
    block_time: i64,
    fluid_time: i64,
}

#[derive(Default)]
struct ScheduledQueues {
    chunks: Vec<ScheduledChunk>,
    blocks: ChunkTickMerge,
    fluids: ChunkTickMerge,
}

impl ScheduledQueues {
    // Advance each clock once. No chunk can spend the shared budget until
    // every other chunk has supplied its first due tick.
    fn advance(&mut self, position: Vector2<i32>, chunk: &SyncChunk) {
        let index = self.chunks.len();
        let block_time = chunk.block_ticks.next_tick();
        let fluid_time = chunk.fluid_ticks.next_tick();
        if chunk.block_ticks.saved_ticks_will_change(block_time, true)
            || chunk.fluid_ticks.saved_ticks_will_change(fluid_time, true)
        {
            chunk.mark_dirty(true);
        }
        if let Some(head) = chunk.block_ticks.due_head(block_time) {
            self.blocks.push(index, head);
        }
        if let Some(head) = chunk.fluid_ticks.due_head(fluid_time) {
            self.fluids.push(index, head);
        }
        self.chunks.push(ScheduledChunk {
            position,
            chunk: chunk.clone(),
            block_time,
            fluid_time,
        });
    }

    fn drain(
        mut self,
        loaded: &LoadedChunks,
        scheduled: &DashSet<Vector2<i32>>,
        ticks: &mut TickData,
    ) {
        self.blocks
            .merge(&mut ticks.block_ticks, |index, next, out, limit| {
                let entry = &self.chunks[index];
                let live = loaded.get(&entry.position)?;
                if !Arc::ptr_eq(live.value(), &entry.chunk) {
                    return None;
                }
                let (head, saved) = live
                    .block_ticks
                    .drain_due(entry.block_time, next, out, limit);
                if saved {
                    live.mark_dirty(true);
                }
                head
            });
        self.fluids
            .merge(&mut ticks.fluid_ticks, |index, next, out, limit| {
                let entry = &self.chunks[index];
                let live = loaded.get(&entry.position)?;
                if !Arc::ptr_eq(live.value(), &entry.chunk) {
                    return None;
                }
                let (head, saved) = live
                    .fluid_ticks
                    .drain_due(entry.fluid_time, next, out, limit);
                if saved {
                    live.mark_dirty(true);
                }
                head
            });
        for entry in self.chunks {
            if entry.chunk.block_ticks.has_ticks() || entry.chunk.fluid_ticks.has_ticks() {
                scheduled.insert(entry.position);
            }
        }
    }
}

fn commit_ticks(
    batch: &mut RegionTickBatch,
    loaded: &LoadedChunks,
    scheduled: &DashSet<Vector2<i32>>,
    due: &mut ScheduledQueues,
) {
    for input in &mut batch.chunks {
        if let Some(current) = loaded.get(&input.position) {
            if input.random_ticks && !Arc::ptr_eq(current.value(), &input.chunk) {
                // Admission reserved samples for the original chunk's section count.
                input.resample_sections = Some(input.chunk.section.count);
                input.chunk = current.value().clone();
                input.samples = 0..0;
            }
            if input.scheduled {
                scheduled.remove(&input.position);
                due.advance(input.position, current.value());
            }
        } else {
            input.samples = 0..0;
        }
    }
}

fn sample_seeded(
    chunk: &ChunkData,
    speed: i64,
    section_limit: usize,
    seed: u64,
    output: &mut Vec<RandomTickSample>,
) {
    let mut random = Xoroshiro::from_seed(seed);
    sample_sections(
        chunk,
        speed,
        section_limit,
        || u32::from_ne_bytes(random.next_i32().to_ne_bytes()),
        output,
    );
}

/// Appends random tick candidates from sections that contain ticking blocks or fluids.
///
/// Each eligible section gets `speed` attempts. A position can contribute
/// both a block tick and a fluid tick to the same sample.
pub fn sample_chunk(
    chunk: &ChunkData,
    speed: i64,
    random: impl FnMut() -> u32,
    output: &mut Vec<RandomTickSample>,
) {
    sample_sections(chunk, speed, usize::MAX, random, output);
}

pub(crate) fn sample_sections(
    chunk: &ChunkData,
    speed: i64,
    section_limit: usize,
    mut random: impl FnMut() -> u32,
    output: &mut Vec<RandomTickSample>,
) {
    let mask = chunk.section.randomly_ticking_mask.load();
    if mask.iter().all(|&word| word == 0) {
        return;
    }
    let sections = chunk
        .section
        .block_sections
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for i in crate::chunk::iter_random_tick_sections(mask)
        .take(section_limit)
        .take_while(|&i| i < chunk.section.count)
    {
        let Some(section) = sections.get(i) else {
            break;
        };
        let y_base = chunk.section.min_y + i as i32 * 16;
        for _ in 0..speed {
            let r = random();
            let x = (r & 0xF) as usize;
            let y = ((r >> 4) & 0xF) as usize;
            let z = ((r >> 8) & 0xF) as usize;
            let state = section.get(x, y, z);
            let tick_block = has_random_ticks(state);
            let tick_fluid = has_random_ticking_fluid(state);
            if tick_block || tick_fluid {
                output.push(RandomTickSample {
                    position: BlockPos::new(
                        chunk.x * 16 + x as i32,
                        y_base + y as i32,
                        chunk.z * 16 + z as i32,
                    ),
                    tick_block,
                    tick_fluid,
                });
            }
        }
    }
}

/// Advances a loaded chunk's block and fluid queues by one tick.
///
/// The chunk stays in `scheduled` while either queue has pending updates.
pub fn step_scheduled(
    loaded: &LoadedChunks,
    scheduled: &DashSet<Vector2<i32>>,
    position: Vector2<i32>,
    ticks: &mut TickData,
) {
    // Producers insert after enqueueing. Removing before draining prevents losing their marker.
    if let Some(chunk) = loaded.get(&position) {
        scheduled.remove(&position);
        collect_scheduled(chunk.value(), scheduled, position, ticks);
    }
}

fn collect_scheduled(
    chunk: &ChunkData,
    scheduled: &DashSet<Vector2<i32>>,
    position: Vector2<i32>,
    ticks: &mut TickData,
) {
    let (pending_blocks, saved_blocks) = chunk.block_ticks.append_due(&mut ticks.block_ticks);
    let (pending_fluids, saved_fluids) = chunk.fluid_ticks.append_due(&mut ticks.fluid_ticks);
    // A reload must not restore an old delay or repeat an update that already ran.
    if saved_blocks || saved_fluids {
        chunk.mark_dirty(true);
    }
    if pending_blocks || pending_fluids {
        scheduled.insert(position);
    }
}

impl Drop for RegionTickScheduler {
    fn drop(&mut self) {
        self.clear_owners();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chunk::{
            ChunkSections,
            palette::{BiomePalette, BlockPalette},
        },
        tick::{ScheduledTick, TickPriority},
    };
    use pumpkin_data::{Block, fluid::Fluid};
    use pumpkin_scheduler::{RegionDomainId, RegionRoute};
    use std::time::Duration;

    #[test]
    fn advancing_a_saved_delay_and_consuming_the_last_update_both_require_a_save() {
        let chunk = ChunkData::empty(0, 0);
        let pos = Vector2::new(0, 0);
        let scheduled = DashSet::new();
        let update = ScheduledTick {
            position: BlockPos::new(0, 0, 0),
            value: &Block::STONE,
            delay: 2,
            priority: TickPriority::Normal,
        };
        chunk.block_ticks.schedule_tick(&update, 0, 1);
        let mut ticks = TickData::default();
        for (delay, expected) in [(2, 0), (1, 1)] {
            chunk.mark_dirty(false);
            assert_eq!(chunk.block_ticks.to_vec()[0].delay, delay);
            collect_scheduled(&chunk, &scheduled, pos, &mut ticks);
            assert_eq!(ticks.block_ticks.len(), expected);
            assert!(chunk.is_dirty());
        }
        chunk.mark_dirty(false);
        collect_scheduled(&chunk, &scheduled, pos, &mut ticks);
        assert!(!chunk.is_dirty());

        chunk.block_ticks.schedule_tick(&update, 3, 2);
        for expected in [1, 2] {
            collect_scheduled(&chunk, &scheduled, pos, &mut ticks);
            assert_eq!(ticks.block_ticks.len(), expected);
            assert!(!chunk.is_dirty());
        }
    }

    #[test]
    fn consuming_a_loaded_fluid_tick_requires_a_save() {
        let mut chunk = ChunkData::empty(0, 0);
        chunk.fluid_ticks = std::iter::once(ScheduledTick {
            position: BlockPos::new(0, 0, 0),
            value: &Fluid::LAVA,
            delay: 1,
            priority: TickPriority::Normal,
        })
        .collect();
        chunk.mark_dirty(false);
        let mut ticks = TickData::default();
        collect_scheduled(&chunk, &DashSet::new(), Vector2::new(0, 0), &mut ticks);
        assert_eq!(ticks.fluid_ticks.len(), 1);
        assert!(chunk.is_dirty());
    }

    fn schedule_both(
        chunk: &ChunkData,
        pos: BlockPos,
        delay: i32,
        priority: TickPriority,
        order: i64,
    ) {
        chunk.block_ticks.schedule_tick(
            &ScheduledTick {
                position: pos,
                value: &Block::STONE,
                delay,
                priority,
            },
            10,
            order,
        );
        chunk.fluid_ticks.schedule_tick(
            &ScheduledTick {
                position: pos,
                value: &Fluid::WATER,
                delay,
                priority,
            },
            10,
            order,
        );
    }

    #[test]
    fn regional_queues_compare_priority_only_between_chunk_heads() {
        let loaded = LoadedChunks::default();
        let scheduled = DashSet::new();
        let a = ChunkData::empty_sync(0, 0);
        let b = ChunkData::empty_sync(1, 0);
        let first = BlockPos::new(0, 0, 0);
        let behind = BlockPos::new(1, 0, 0);
        let urgent = BlockPos::new(16, 0, 0);
        schedule_both(&a, first, -1, TickPriority::Low, 0);
        schedule_both(&a, behind, 0, TickPriority::VeryHigh, 1);
        schedule_both(&b, urgent, 0, TickPriority::High, 2);
        for (pos, chunk) in [(first.chunk_position(), a), (urgent.chunk_position(), b)] {
            loaded.insert(pos, chunk);
            scheduled.insert(pos);
        }
        let ticks = RegionTickScheduler::new()
            .tick_sync(&loaded, &scheduled, &FxHashSet::default(), 0, 0)
            .unwrap();
        let expected = [urgent, first, behind];
        assert!(
            ticks
                .block_ticks
                .iter()
                .map(|tick| tick.position)
                .eq(expected)
        );
        assert!(
            ticks
                .fluid_ticks
                .iter()
                .map(|tick| tick.position)
                .eq(expected)
        );
        assert!(scheduled.is_empty());
    }

    #[tokio::test]
    async fn regional_queues_apply_the_limit_after_comparing_chunk_heads() {
        use crate::tick::MAX_SCHEDULED_TICKS_PER_TICK as LIMIT;
        let loaded = Arc::new(LoadedChunks::default());
        let scheduled = Arc::new(DashSet::new());
        let a = ChunkData::empty_sync(0, 0);
        let b = ChunkData::empty_sync(1, 0);
        for i in 0..LIMIT as i32 {
            let pos = BlockPos::new(i & 15, i >> 8, (i >> 4) & 15);
            schedule_both(&a, pos, 0, TickPriority::Low, i64::from(i));
        }
        let urgent = BlockPos::new(16, 0, 0);
        schedule_both(&b, urgent, 0, TickPriority::High, LIMIT as i64);
        let first = Vector2::new(0, 0);
        loaded.insert(first, a);
        loaded.insert(urgent.chunk_position(), b);
        scheduled.insert(first);
        scheduled.insert(urgent.chunk_position());
        // The collector visits active chunks before scheduled-only chunks in the same cell.
        let active = std::iter::once(first).collect();
        let scheduler = RegionTickScheduler::new();
        let ticks = scheduler
            .tick(loaded.clone(), scheduled.clone(), &active, 0, 0)
            .await
            .unwrap();
        assert_eq!(ticks.block_ticks.len(), LIMIT);
        assert_eq!(ticks.fluid_ticks.len(), LIMIT);
        assert_eq!(ticks.block_ticks[0].position, urgent);
        assert_eq!(ticks.fluid_ticks[0].position, urgent);
        assert!(scheduled.contains(&first));
        let next = scheduler
            .tick_sync(&loaded, &scheduled, &active, 0, 0)
            .unwrap();
        assert_eq!(next.block_ticks.len(), 1);
        assert_eq!(next.fluid_ticks.len(), 1);
        assert_eq!(next.block_ticks[0].sub_tick_order, LIMIT as i64 - 1);
        assert_eq!(next.fluid_ticks[0].sub_tick_order, LIMIT as i64 - 1);
        assert!(scheduled.is_empty());
    }

    type Fixture = (
        Arc<LoadedChunks>,
        Arc<DashSet<Vector2<i32>>>,
        FxHashSet<Vector2<i32>>,
    );

    fn fixture() -> Fixture {
        let loaded = Arc::new(LoadedChunks::default());
        let scheduled = Arc::new(DashSet::new());
        let mut active = FxHashSet::default();
        for (i, (x, z)) in [
            (-65, 0),
            (-1, -33),
            (0, 0),
            (31, 31),
            (32, 32),
            (64, 0),
            (1000, -1000),
        ]
        .into_iter()
        .enumerate()
        {
            let mut chunk = ChunkData::empty(x, z);
            chunk.section = ChunkSections::from_palettes(
                vec![
                    BlockPalette::Homogeneous(Block::GRASS_BLOCK.default_state.id),
                    BlockPalette::Homogeneous(Block::LAVA.default_state.id),
                    BlockPalette::Homogeneous(Block::STONE.default_state.id),
                ]
                .into_boxed_slice(),
                vec![BiomePalette::default(); 3].into_boxed_slice(),
                -32,
            );
            chunk.block_ticks.schedule_tick(
                &ScheduledTick {
                    position: BlockPos::new(x * 16, 0, z * 16),
                    value: &Block::STONE,
                    delay: 1 + (i % 3) as i32,
                    priority: if i % 2 == 0 {
                        TickPriority::High
                    } else {
                        TickPriority::Low
                    },
                },
                0,
                20 - i as i64,
            );
            chunk.fluid_ticks.schedule_tick(
                &ScheduledTick {
                    position: BlockPos::new(x * 16, 1, z * 16),
                    value: &Fluid::LAVA,
                    delay: 1 + (i % 2) as i32,
                    priority: TickPriority::Normal,
                },
                0,
                i as i64,
            );
            let pos = Vector2::new(x, z);
            loaded.insert(pos, Arc::new(chunk));
            scheduled.insert(pos);
            if i < 6 {
                active.insert(pos);
            }
        }
        scheduled.insert(Vector2::new(99, 99));
        (loaded, scheduled, active)
    }

    #[test]
    fn a_replacement_chunk_cannot_exceed_its_serial_sampling_budget() {
        let (loaded, _, _) = fixture();
        let chunk = loaded.get(&Vector2::new(0, 0)).unwrap();
        let mut samples = Vec::new();
        sample_chunk(&chunk, 3, || 0, &mut samples);
        assert_eq!(samples.len(), 6);

        // The original chunk had one ticking section. Its replacement has two.
        samples.clear();
        sample_sections(&chunk, 3, 1, || 0, &mut samples);
        assert_eq!(samples.len(), 3);
    }

    fn replay(workers: usize, speed: i64, synchronous: bool) -> Vec<Vec<RandomTickSample>> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (loaded, scheduled, active) = fixture();
                let (reference_loaded, reference_scheduled, _) = fixture();
                let scheduler = RegionTickScheduler::new();
                let cpu = rayon::ThreadPoolBuilder::new()
                    .num_threads(workers)
                    .build()
                    .unwrap();
                let mut trace = Vec::new();
                for tick in 0..5 {
                    let seed = 123 + tick;
                    let mut expected = TickData::default();
                    let mut random = Xoroshiro::from_seed(seed);
                    for pos in &active {
                        sample_seeded(
                            reference_loaded.get(pos).unwrap().value(),
                            speed,
                            usize::MAX,
                            u64::from_ne_bytes(random.next_i64().to_ne_bytes()),
                            &mut expected.random_ticks,
                        );
                    }
                    let positions: Vec<_> = reference_scheduled.iter().map(|pos| *pos).collect();
                    for pos in positions {
                        step_scheduled(&reference_loaded, &reference_scheduled, pos, &mut expected);
                    }
                    expected.block_ticks.sort_unstable();
                    expected.fluid_ticks.sort_unstable();
                    let actual = if synchronous {
                        cpu.install(|| {
                            scheduler.tick_sync(&loaded, &scheduled, &active, speed, seed)
                        })
                    } else {
                        scheduler
                            .tick(loaded.clone(), scheduled.clone(), &active, speed, seed)
                            .await
                    }
                    .unwrap();
                    assert_eq!(actual.random_ticks, expected.random_ticks);
                    assert_eq!(actual.random_ticks.len(), 6 * 2 * speed as usize);
                    let block_trace = |ticks: &TickData| {
                        ticks
                            .block_ticks
                            .iter()
                            .map(|tick| {
                                (
                                    tick.position,
                                    tick.priority,
                                    tick.sub_tick_order,
                                    tick.value.id,
                                )
                            })
                            .collect::<Vec<_>>()
                    };
                    let fluid_trace = |ticks: &TickData| {
                        ticks
                            .fluid_ticks
                            .iter()
                            .map(|tick| {
                                (
                                    tick.position,
                                    tick.priority,
                                    tick.sub_tick_order,
                                    tick.value.id,
                                )
                            })
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(block_trace(&actual), block_trace(&expected));
                    assert_eq!(fluid_trace(&actual), fluid_trace(&expected));
                    let expected_blocks = [3, 2, 2, 0, 0];
                    let expected_fluids = [4, 3, 0, 0, 0];
                    assert_eq!(actual.block_ticks.len(), expected_blocks[tick as usize]);
                    assert_eq!(actual.fluid_ticks.len(), expected_fluids[tick as usize]);
                    trace.push(actual.random_ticks);
                }
                assert!(scheduled.is_empty());
                scheduler.shutdown().await;
                assert!(matches!(
                    scheduler.tick(loaded, scheduled, &active, 7, 1).await,
                    Err(SchedulerError::Stopped)
                ));
                trace
            })
    }

    #[test]
    fn idle_cells_resume_sampling_and_advance_new_scheduled_ticks() {
        let (loaded, _, active) = fixture();
        let scheduled = DashSet::new();
        let scheduler = RegionTickScheduler::new();
        let position = Vector2::new(0, 0);
        let original = loaded
            .insert(position, Arc::new(ChunkData::empty(0, 0)))
            .unwrap();
        let active: FxHashSet<_> = active.into_iter().filter(|&pos| pos == position).collect();
        scheduler
            .tick_sync(&loaded, &scheduled, &active, 3, 42)
            .unwrap();
        let route = scheduler.owner_at(position).route();
        let (batches, count) = scheduler
            .collect_batches(
                &loaded,
                &scheduled,
                active.iter(),
                3,
                42,
                &DeferredRegions::default(),
            )
            .unwrap();
        assert!(batches.is_empty());
        assert_eq!(count, 0);
        assert_eq!(scheduler.owner_at(position).route(), route);

        loaded.insert(position, original);
        let ticks = scheduler
            .tick_sync(&loaded, &scheduled, &active, 3, 42)
            .unwrap();
        assert_eq!(ticks.random_ticks.len(), 6);
        scheduled.insert(position);
        for _ in 0..2 {
            let ticks = scheduler
                .tick_sync(&loaded, &scheduled, &active, 0, 42)
                .unwrap();
            assert!(ticks.block_ticks.is_empty());
        }
        let ticks = scheduler
            .tick_sync(&loaded, &scheduled, &active, 0, 42)
            .unwrap();
        assert_eq!(ticks.block_ticks.len(), 1);
        assert!(!scheduled.contains(&position));
        loaded.remove(&position);
        scheduler
            .tick_sync(&loaded, &scheduled, &active, 0, 42)
            .unwrap();
        assert_eq!(scheduler.region_count(), 0);
        assert_eq!(scheduler.buffered_bytes.load(Ordering::Acquire), 0);
    }

    #[test]
    fn cells_reuse_storage_without_retaining_unloaded_chunks() {
        let (loaded, _, mut active) = fixture();
        let scheduled = DashSet::new();
        let scheduler = RegionTickScheduler::new();
        let position = Vector2::new(0, 0);
        let buffer = || {
            let regions = scheduler.regions.lock().unwrap();
            let batch = &regions.cells[regions.indices[&position]].batch;
            assert!(batch.chunks.is_empty() && batch.samples.is_empty());
            assert!(batch.chunks.capacity() >= 2);
            assert!(batch.samples.capacity() >= 12);
            (
                batch.chunks.as_ptr(),
                batch.samples.as_ptr(),
                regions.membership.as_ptr(),
            )
        };
        let first = scheduler
            .tick_sync(&loaded, &scheduled, &active, 3, 42)
            .unwrap();
        let storage = buffer();
        let reserved = scheduler.buffered_bytes.load(Ordering::Acquire);
        assert!(reserved > 0);
        let route = scheduler.owner_at(position).route();
        let second = scheduler
            .tick_sync(&loaded, &scheduled, &active, 3, 42)
            .unwrap();
        assert_eq!(first.random_ticks, second.random_ticks);
        assert_eq!(scheduler.buffered_bytes.load(Ordering::Acquire), reserved);
        assert_eq!(storage, buffer());

        let old = Arc::downgrade(loaded.get(&position).unwrap().value());
        loaded.remove(&position);
        assert!(old.upgrade().is_none());
        active.remove(&Vector2::new(-65, 0));
        active.insert(Vector2::new(1000, -1000));
        for _ in 0..2 {
            let ticks = scheduler
                .tick_sync(&loaded, &scheduled, &active, 3, 42)
                .unwrap();
            assert_eq!(ticks.random_ticks.len(), (active.len() - 1) * 6);
            let regions = scheduler.regions.lock().unwrap();
            for &(pos, index) in &regions.membership {
                assert_eq!(regions.cells[index].position, cell_at(pos));
                assert_ne!(pos, position);
            }
        }
        loaded.insert(position, ChunkData::empty_sync(0, 0));
        scheduler
            .tick_sync(&loaded, &scheduled, &active, 3, 42)
            .unwrap();
        assert_eq!(scheduler.owner_at(position).route(), route);
        assert_eq!(storage, buffer());

        scheduler
            .tick_sync(&loaded, &scheduled, &active, 0, 42)
            .unwrap();
        assert_eq!(scheduler.buffered_bytes.load(Ordering::Acquire), 0);
        assert_eq!(scheduler.owner_at(position).route(), route);
    }

    #[tokio::test]
    async fn random_tick_order_skips_unloaded_and_deferred_chunks() {
        let (loaded, scheduled, active) = fixture();
        let directory = crate::region::RegionDirectory::default();
        let late = Vector2::new(-65, 0);
        directory.chunk_changed(late);
        directory
            .maintain(|pos| loaded.contains_key(&pos))
            .await
            .unwrap();
        let route = directory.region_at(late).unwrap();
        let mut deferred = DeferredRegions::default();
        directory.defer_regions(&mut deferred, &std::iter::once(route).collect());

        let mut remaining = active.iter().copied().filter(|&pos| pos != late);
        let unloaded = remaining.next().unwrap();
        loaded.remove(&unloaded);
        let mut regions = TickRegions::default();
        let count = collect_tick_inputs(
            &mut regions,
            &loaded,
            &scheduled,
            active.iter(),
            0,
            &deferred,
        )
        .unwrap();
        assert_eq!(count, active.len() - 2);
        let order = regions.membership[..count].iter().map(|&(pos, _)| pos);
        assert!(order.eq(remaining));
    }

    #[test]
    fn tickable_sections_affect_sampling_work_but_not_reserved_bytes() {
        let (loaded, scheduled, active) = fixture();
        let mut regions = TickRegions::default();
        collect_tick_inputs(
            &mut regions,
            &loaded,
            &scheduled,
            active.iter(),
            0,
            &crate::region::DeferredRegions::default(),
        )
        .unwrap();
        let inputs = &regions.cells[regions.indices[&Vector2::new(0, 0)]]
            .batch
            .chunks;
        let before = tick_batch_cost(inputs, 3).unwrap();
        assert_eq!(before.estimated_samples, 12);
        for input in inputs {
            let mask = &input.chunk.section.randomly_ticking_mask;
            for section in crate::chunk::iter_random_tick_sections(mask.load()) {
                mask.set(section, false);
            }
        }
        let after = tick_batch_cost(inputs, 3).unwrap();
        assert_eq!(after.estimated_samples, 0);
        assert_eq!(before.bytes, after.bytes);
    }

    #[tokio::test]
    async fn sparse_selection_preserves_seeded_samples_across_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::level::{Level, LoadedChunkChange};
        use crate::tick::ActiveChunks;
        use pumpkin_config::world::LevelConfig;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let level = Level::from_root_folder(
            &LevelConfig::default(),
            folder.path().to_path_buf(),
            0,
            Dimension::OVERWORLD,
        )?;
        let (loaded, _, _) = fixture();
        let mut active = ActiveChunks::default();
        let mut original = FxHashSet::default();
        for pos in loaded
            .iter()
            .map(|entry| *entry.key())
            .chain((1..256).map(|x| Vector2::new(x, -1)))
        {
            active.insert(pos);
            original.insert(pos);
        }
        active.index_tick_order();
        let active = Arc::new(active);
        let scheduler = RegionTickScheduler::new();
        let scheduled = DashSet::new();
        let deferred = DeferredRegions::default();
        // Publish one more chunk between passes. The new chunk must draw
        // its seed at its place in the active set, even if it loaded last.
        for entry in loaded.iter() {
            let pos = *entry.key();
            level.loaded_chunks.insert(pos, entry.value().clone());
            level
                .loaded_chunk_changes
                .push(LoadedChunkChange::Loaded(pos));
            let positions = level.loaded_active_chunks(&active);
            let reference =
                scheduler.tick_sync(&level.loaded_chunks, &scheduled, &original, 7, 123)?;
            let actual = scheduler.tick_sync_except(
                &level.loaded_chunks,
                &scheduled,
                positions.iter(),
                7,
                123,
                &deferred,
            )?;
            assert_eq!(actual.random_ticks, reference.random_ticks);
            assert_eq!(actual.random_ticks.len(), 14 * positions.len());
        }
        scheduler.shutdown().await;
        level.shutdown().await;
        Ok(())
    }

    #[test]
    fn replay_preserves_random_order_and_due_ticks_across_worker_counts() {
        for speed in [7, 2048] {
            let expected = replay(1, speed, false);
            assert_eq!(expected, replay(4, speed, false));
            assert_eq!(expected, replay(1, speed, true));
            assert_eq!(expected, replay(4, speed, true));
        }
    }

    #[test]
    fn too_many_cells_request_bounded_collection() {
        let scheduler = RegionTickScheduler::new();
        let loaded = LoadedChunks::default();
        let scheduled = DashSet::new();
        let mut active = FxHashSet::default();
        let chunk = ChunkData::empty_sync(0, 0);
        for index in 0..=MAXIMUM_REGIONS {
            let pos = Vector2::new(index as i32 * 64, 0);
            loaded.insert(pos, chunk.clone());
            active.insert(pos);
        }
        assert!(matches!(
            scheduler.tick_sync(&loaded, &scheduled, &active, 3, 42),
            Err(SchedulerError::QueueFull { .. })
        ));
        assert_eq!(scheduler.region_count(), 0);
    }

    #[tokio::test]
    async fn rejected_tick_leaves_due_work_for_the_next_attempt() {
        let (loaded, scheduled, active) = fixture();
        let scheduler = RegionTickScheduler::new();
        assert!(matches!(
            scheduler
                .tick(loaded.clone(), scheduled.clone(), &active, i64::MAX, 1)
                .await,
            Err(SchedulerError::QueueBytesFull { .. })
        ));
        let ticks = scheduler
            .tick(loaded, scheduled, &active, 0, 1)
            .await
            .unwrap();
        assert_eq!(ticks.block_ticks.len(), 3);
        assert_eq!(ticks.fluid_ticks.len(), 4);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn failed_collection_cleans_up_before_the_next_admission() {
        let (loaded, scheduled, active) = fixture();
        let scheduler = RegionTickScheduler::new();
        let (rejected, accepted) = tokio::join!(
            biased;
            scheduler.tick(loaded.clone(), scheduled.clone(), &active, i64::MAX, 1),
            scheduler.tick(loaded, scheduled, &active, 0, 2),
        );
        assert!(matches!(
            rejected,
            Err(SchedulerError::QueueBytesFull { .. })
        ));
        let ticks = accepted.unwrap();
        assert_eq!(ticks.block_ticks.len(), 3);
        assert_eq!(ticks.fluid_ticks.len(), 4);
        assert!(scheduler.region_count() > 0);
        scheduler.shutdown().await;
    }

    #[test]
    fn taller_replacement_stays_within_the_original_sample_budget() {
        let (loaded, _, _) = fixture();
        let position = Vector2::new(0, 0);
        let scheduler = RegionTickScheduler::new();
        let scheduled = DashSet::new();
        let speed = 7;
        let (pending, count) = scheduler
            .collect_batches(
                &loaded,
                &scheduled,
                std::iter::once(&position),
                speed,
                42,
                &DeferredRegions::default(),
            )
            .unwrap();
        let batches = pending
            .into_iter()
            .map(|(owner, batch, _)| (owner, sample_chunks(batch, speed)))
            .collect();
        let sections = loaded.get(&position).unwrap().section.count;
        let mut replacement = ChunkData::empty(0, 0);
        replacement.section = ChunkSections::from_palettes(
            vec![BlockPalette::Homogeneous(Block::LAVA.default_state.id); sections + 1]
                .into_boxed_slice(),
            vec![BiomePalette::default(); sections + 1].into_boxed_slice(),
            0,
        );
        loaded.insert(position, Arc::new(replacement));

        let ticks = scheduler.finish_tick(batches, &loaded, &scheduled, count, speed);
        assert_eq!(ticks.random_ticks.len(), sections * speed as usize);
        assert!(ticks.random_ticks.iter().all(|sample| sample.tick_fluid));
    }

    #[tokio::test]
    async fn reloaded_chunk_recomputes_samples_and_consumes_only_the_new_queues() {
        let (loaded, scheduled, _) = fixture();
        let position = Vector2::new(0, 0);
        let old = loaded.get(&position).unwrap().value().clone();
        let mut samples = Vec::new();
        sample_seeded(&old, 1, old.section.count, 0, &mut samples);
        let mut batch = RegionTickBatch {
            chunks: vec![ChunkTickBatch {
                position,
                chunk: old.clone(),
                random_ticks: true,
                scheduled: true,
                seed: 0,
                samples: 0..samples.len(),
                resample_sections: None,
            }],
            samples,
            memory_permit: None,
        };
        loaded.remove(&position);
        let mut missing = TickData::default();
        commit_ticks(
            &mut batch,
            &loaded,
            &scheduled,
            &mut ScheduledQueues::default(),
        );
        assert!(scheduled.contains(&position));
        step_scheduled(&loaded, &scheduled, position, &mut missing);
        assert!(scheduled.contains(&position));
        assert!(old.block_ticks.has_ticks());
        let replacement = ChunkData::empty_sync(0, 0);
        loaded.insert(position, replacement);
        let mut ticks = TickData::default();
        let mut due = ScheduledQueues::default();
        commit_ticks(&mut batch, &loaded, &scheduled, &mut due);
        due.drain(&loaded, &scheduled, &mut ticks);
        assert_eq!(batch.chunks[0].resample_sections, Some(old.section.count));
        assert!(batch.chunks[0].samples.is_empty());
        assert!(ticks.block_ticks.is_empty());
        assert!(old.block_ticks.has_ticks());
        assert!(!scheduled.contains(&position));
    }

    #[tokio::test]
    async fn leaving_and_reentering_a_cell_invalidates_its_former_owner() {
        let (loaded, scheduled, active) = fixture();
        let scheduler = RegionTickScheduler::new();
        scheduler
            .tick(loaded.clone(), scheduled.clone(), &active, 0, 1)
            .await
            .unwrap();
        let cell = Vector2::new(0, 0);
        let former = scheduler.owner_at(cell);
        scheduler
            .tick(
                Arc::new(LoadedChunks::default()),
                Arc::new(DashSet::new()),
                &FxHashSet::default(),
                0,
                1,
            )
            .await
            .unwrap();
        scheduler
            .tick(loaded, scheduled, &active, 0, 1)
            .await
            .unwrap();
        let current = scheduler.owner_at(cell);
        assert_ne!(former.route(), current.route());
        assert!(matches!(
            former.step(former.route(), None, |_, _| ()),
            Err(SchedulerError::Stopped)
        ));
        assert!(matches!(
            current.step(former.route(), None, |_, _| ()),
            Err(SchedulerError::StaleRegion { .. })
        ));
        scheduler.shutdown().await;
    }
    #[tokio::test]
    async fn shutdown_waits_for_pending_tick_to_commit() {
        let cpu = TickWorkerPool::get().unwrap();
        let permits = cpu
            .job_slots
            .clone()
            .acquire_many_owned(cpu.max_concurrent_jobs as u32)
            .await
            .unwrap();
        let (loaded, scheduled, active) = fixture();
        let scheduler = Arc::new(RegionTickScheduler::new());
        let work = scheduler.clone();
        let pending =
            tokio::spawn(async move { work.tick(loaded, scheduled, &active, 2048, 0).await });
        tokio::time::timeout(Duration::from_secs(5), async {
            while scheduler.region_count() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let stopping = scheduler.clone();
        let shutdown = tokio::spawn(async move {
            stopping.shutdown().await;
        });
        tokio::task::yield_now().await;
        assert!(!shutdown.is_finished());
        assert!(
            scheduler
                .run_serial(|| panic!("entered compatibility while a region tick was pending"))
                .is_none()
        );
        drop(permits);
        let ticks = tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ticks.block_ticks.len(), 3);
        assert_eq!(ticks.fluid_ticks.len(), 4);
        shutdown.await.unwrap();
        assert_eq!(scheduler.region_count(), 0);
        assert_eq!(scheduler.buffered_bytes.load(Ordering::Acquire), 0);
    }
    #[test]
    fn retained_tick_bytes_survive_owner_retirement_until_the_job_finishes() {
        let world = Arc::new(AtomicUsize::new(0));
        let owner = RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(100),
                generation: 1,
            },
            TickMemoryUsage::default(),
        );
        let permit = TickBytePermit::acquire(&world, &owner, REGION_BYTES).unwrap();
        assert!(matches!(
            TickBytePermit::acquire(&world, &owner, 1),
            Err(SchedulerError::QueueBytesFull { .. })
        ));
        owner.stop();
        assert_eq!(world.load(Ordering::Acquire), REGION_BYTES);
        drop(permit);
        assert_eq!(world.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn region_byte_rejection_cannot_consume_another_admitted_regions_ticks() {
        let loaded = Arc::new(LoadedChunks::default());
        let scheduled = Arc::new(DashSet::new());
        let mut active = FxHashSet::default();
        for (x, sections) in [(0, 1), (32, 3)] {
            let mut chunk = ChunkData::empty(x, 0);
            chunk.section = ChunkSections::new(sections, 0);
            chunk.block_ticks.schedule_tick(
                &ScheduledTick {
                    position: BlockPos::new(x * 16, 0, 0),
                    value: &Block::STONE,
                    delay: 0,
                    priority: TickPriority::Normal,
                },
                0,
                0,
            );
            let position = Vector2::new(x, 0);
            loaded.insert(position, Arc::new(chunk));
            scheduled.insert(position);
            active.insert(position);
        }
        let scheduler = RegionTickScheduler::new();
        assert!(matches!(
            scheduler
                .tick(loaded.clone(), scheduled.clone(), &active, 1_000_000, 0)
                .await,
            Err(SchedulerError::QueueBytesFull { .. })
        ));
        let ticks = scheduler
            .tick(loaded, scheduled, &active, 0, 0)
            .await
            .unwrap();
        assert_eq!(ticks.block_ticks.len(), 2);
        scheduler.shutdown().await;
    }
}
